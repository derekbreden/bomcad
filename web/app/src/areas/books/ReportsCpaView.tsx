/**
 * Reports & CPA View — Full Bookkeeper/Controller Close Workbench & 100% Live HANA Finance:
 * 1. Dynamic Line-by-Line Cash & Accrual P&L (C12 `account_sections` priority, exact vertical sums)
 *    + Cash-to-Accrual Bridge subtab.
 * 2. Full Expanded Balance Sheet, Enterprise / Dimension P&L, Multi-Bank Cash Flow, Trial Balance.
 * 3. Bookkeeper & Controller Close Drawers: Post Manual JE (balanced Dr/Cr + dims + Period 13),
 *    Reverse JE, Close/Reopen Fiscal Period, Multi-Entity Group Consolidation, CPA .zip & CSV import.
 * 4. 100% Live HANA Finance (dynamic BUKRS/WERKS/As-Of/Currency — zero hardcoded BKQ_* in live mode)
 *    including Dual-Ledger TB, Consolidated BS, FBL1N/FBL5N, MRBR/WRX, Controlling P&L, Dual-Book
 *    Assets, Material Ledger CKM3N, Treasury & Fiscal (FEBKO/REGUH/FQM_FLOW/T007A/OB52/T009),
 *    and Sensitive Master-Data Change Audit (CDHDR/CDPOS with PII masking badges).
 */

import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  Archive,
  ArrowLeftRight,
  Building2,
  CheckCircle2,
  Download,
  FileBarChart2,
  FilePlus2,
  History,
  Landmark,
  Layers,
  Lock,
  LogIn,
  Plus,
  Printer,
  RefreshCw,
  RotateCcw,
  Scale,
  ShieldCheck,
  Trash2,
  Upload,
} from "lucide-react";
import { BomcadApiError, bomcadApi, formatApiError } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { DrawerModal } from "../../components/DrawerModal";
import { consumeNavHint, useNavHintListener } from "../../lib/navHints";
import { exportRowsToCsv, printLedgerTable } from "./components/booksExportUtils";
import { ChartOfAccountsPanel } from "./components/ChartOfAccountsPanel";
import { CompanyTaxInfoModal } from "./components/CompanyTaxInfoModal";
import { GeneralLedgerPanel } from "./components/GeneralLedgerPanel";
import {
  DEMO_ACCOUNT_LINES,
  DEMO_DIMENSION_PNL,
  type FinancialLineItem,
} from "../../data/demoWorkspace";
import {
  BKQ_CONSOLIDATED_BS_0L,
  BKQ_CONTROLLING_PNL,
  BKQ_DE_DUAL_LEDGER_ACCOUNTS,
  BKQ_DUAL_BOOK_ASSET,
  BKQ_JP_FBL1N_ITEMS,
  BKQ_MATERIAL_LEDGER_CKM3N,
  BKQ_MRBR_BLOCKED_INVOICE,
  BKQ_WRX_AGING,
  isHanaSandboxTenant,
} from "../../data/hanaSandboxData";
import {
  formatMoney,
  formatShortDate,
  normalizeZero,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
  yearStartIsoDate,
} from "../../lib/format";
import { getProfileConfig, isHanaActiveFromCoverage } from "../../lib/profiles";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { HanaTenantMeta } from "../../types/domain";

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

interface StatementsModel {
  revenue: StatementLine[];
  cogs: StatementLine[];
  variances: StatementLine[];
  opex: StatementLine[];
  fx: StatementLine[];
  totalRevenue: number;
  totalCogs: number;
  grossMargin: number;
  totalVariances: number;
  totalOpex: number;
  totalFxGainLoss: number;
  netIncome: number;
  currentAssets: StatementLine[];
  fixedAssets: StatementLine[];
  totalAssets: number;
  currentLiabilities: StatementLine[];
  longTermLiabilities: StatementLine[];
  totalLiabilities: number;
  equityAccounts: StatementLine[];
  otherEquityAccounts: StatementLine[];
  retainedEarningsAccounts: StatementLine[];
  currentPeriodNetIncome: number;
  totalEquity: number;
  balanceSheetBasis: "cash" | "accrual";
  isBalanced: boolean;
  cashFlow: CashFlowModel;
}

interface DimensionPnlRow {
  dimension: string;
  revenue: number;
  cogs: number;
  grossMargin: number;
  opex: number;
  netIncome: number;
  physicalQty?: number | null;
  physicalUnit?: string | null;
  avgPricePerUnit?: number | null;
  acres?: number | null;
  revenuePerAcre?: number | null;
  expensePerAcre?: number | null;
  netPerAcre?: number | null;
}

const DIMENSION_HUMAN_LABELS: Record<string, string> = {
  enterprise: "By Enterprise",
  class: "By Class",
  field_tract: "By Field / Tract",
  cost_center: "By Cost Center",
  wbs: "By Project / WBS",
};

function formatAccountCount(count: number): string {
  return `${count} ${count === 1 ? "Account" : "Accounts"}`;
}

interface TrialBalanceRow {
  code: string;
  name: string;
  type: string;
  dr: number;
  cr: number;
}

interface ManualJeLineDraft {
  id: string;
  account: string;
  debit: string;
  credit: string;
  memo: string;
  costCenter: string;
  dimKey: string;
  dimVal: string;
}

const LEGACY_VARIANCE_CODES = new Set(["5100", "5110", "5120", "5200", "5210"]);
const LEGACY_FX_CODES = new Set(["6100", "6110"]);

function safeCurrency(raw: unknown, fallback = "USD"): string {
  const s = typeof raw === "string" ? raw.trim().toUpperCase() : "";
  return /^[A-Z]{3}$/.test(s) ? s : fallback;
}

function parseAccountingBasis(raw: unknown): "cash" | "accrual" | null {
  if (typeof raw !== "string") return null;
  const norm = raw.trim().toLowerCase();
  if (norm === "cash") return "cash";
  if (norm === "accrual") return "accrual";
  return null;
}

function defaultEquityAccountName(code: string): string {
  if (code === "3000") return "Owner's Capital";
  if (code === "3100" || code === "3200") return "Retained Earnings";
  if (code === "3300") return "Owner's Draw";
  return `GL Account ${code}`;
}

function isRetainedEarningsLine(line: StatementLine): boolean {
  return (
    line.code === "3100" ||
    line.code === "3200" ||
    line.name.toLowerCase().includes("retained earnings")
  );
}

interface ScheduleFAccountBreakdown {
  accountCode: string;
  accountName: string;
  amount: number;
}

interface ScheduleFLineModel {
  line: string;
  label: string;
  irsReference: string;
  amount: number;
  accounts: ScheduleFAccountBreakdown[];
}

interface Form4797LineModel {
  accountCode: string;
  accountName: string;
  formPart: string;
  taxLineHint: string;
  netAmount: number;
}

interface ScheduleFModel {
  from: string;
  to: string;
  basis: string;
  currency: string;
  partIIncome: ScheduleFLineModel[];
  grossFarmIncomeLine9: number;
  partIIExpenses: ScheduleFLineModel[];
  totalFarmExpensesLine33: number;
  netFarmProfitLine34: number;
  form4797Dispositions: Form4797LineModel[];
  form4797NetTotal: number;
  totalComprehensiveNetIncome: number;
}

function extractScheduleF(raw: Record<string, unknown> | undefined): ScheduleFModel | null {
  if (!raw || typeof raw !== "object") return null;
  const candidate =
    raw.schedule_f && typeof raw.schedule_f === "object"
      ? (raw.schedule_f as Record<string, unknown>)
      : raw;
  if (
    !Array.isArray(candidate.part_i_income) &&
    !Array.isArray(candidate.part_ii_expenses) &&
    candidate.net_farm_profit_line_34 === undefined
  ) {
    return null;
  }

  const mapLines = (arr: unknown): ScheduleFLineModel[] =>
    Array.isArray(arr)
      ? (arr as Array<Record<string, unknown>>).map((item) => ({
          line: String(item.line ?? ""),
          label: String(item.label ?? ""),
          irsReference: String(item.irs_reference ?? ""),
          amount: normalizeZero(parseDecimal((item.amount ?? "0") as string | number)),
          accounts: Array.isArray(item.accounts)
            ? (item.accounts as Array<Record<string, unknown>>).map((a) => ({
                accountCode: String(a.account_code ?? ""),
                accountName: String(a.account_name ?? ""),
                amount: normalizeZero(parseDecimal((a.amount ?? "0") as string | number)),
              }))
            : [],
        }))
      : [];

  const partIIncome = mapLines(candidate.part_i_income);
  const partIIExpenses = mapLines(candidate.part_ii_expenses);
  const form4797Dispositions: Form4797LineModel[] = Array.isArray(candidate.form_4797_part_i_iii)
    ? (candidate.form_4797_part_i_iii as Array<Record<string, unknown>>).map((d) => ({
        accountCode: String(d.account_code ?? ""),
        accountName: String(d.account_name ?? ""),
        formPart: String(d.form_part ?? "Form 4797 Part I / III"),
        taxLineHint: String(d.tax_line_hint ?? "Capital / Sec. 1231 / Sec. 1245 (Not Subject to SE Tax)"),
        netAmount: normalizeZero(parseDecimal((d.net_amount ?? "0") as string | number)),
      }))
    : [];

  const grossFarmIncomeLine9 = normalizeZero(
    candidate.gross_farm_income_line_9 !== undefined
      ? parseDecimal(candidate.gross_farm_income_line_9 as string | number)
      : partIIncome.reduce((s, l) => s + l.amount, 0),
  );
  const totalFarmExpensesLine33 = normalizeZero(
    candidate.total_farm_expenses_line_33 !== undefined
      ? parseDecimal(candidate.total_farm_expenses_line_33 as string | number)
      : partIIExpenses.reduce((s, l) => s + l.amount, 0),
  );
  const netFarmProfitLine34 = normalizeZero(
    candidate.net_farm_profit_line_34 !== undefined
      ? parseDecimal(candidate.net_farm_profit_line_34 as string | number)
      : grossFarmIncomeLine9 - totalFarmExpensesLine33,
  );
  const form4797NetTotal = normalizeZero(
    candidate.form_4797_net_total !== undefined
      ? parseDecimal(candidate.form_4797_net_total as string | number)
      : form4797Dispositions.reduce((s, d) => s + d.netAmount, 0),
  );
  const totalComprehensiveNetIncome = normalizeZero(
    candidate.total_comprehensive_net_income !== undefined
      ? parseDecimal(candidate.total_comprehensive_net_income as string | number)
      : netFarmProfitLine34 + form4797NetTotal,
  );

  return {
    from: String(candidate.from ?? ""),
    to: String(candidate.to ?? ""),
    basis: String(candidate.basis ?? "cash"),
    currency: safeCurrency(candidate.currency, "USD"),
    partIIncome,
    grossFarmIncomeLine9,
    partIIExpenses,
    totalFarmExpensesLine33,
    netFarmProfitLine34,
    form4797Dispositions,
    form4797NetTotal,
    totalComprehensiveNetIncome,
  };
}

function buildPreviewScheduleF(basis: "cash" | "accrual", from: string, to: string): ScheduleFModel {
  const partIIncome: ScheduleFLineModel[] = [
    {
      line: "2",
      label: "Sales of livestock, produce, grains, and other products you raised",
      irsReference: "Schedule F Part I, Line 2",
      amount: basis === "cash" ? 312450 : 348900,
      accounts: [{ accountCode: "4120", accountName: "Grain & Crop Sales", amount: basis === "cash" ? 312450 : 348900 }],
    },
    {
      line: "4b",
      label: "Agricultural program payments (taxable amount)",
      irsReference: "Schedule F Part I, Line 4b",
      amount: 14200,
      accounts: [{ accountCode: "4200", accountName: "USDA / Gov Program Payments", amount: 14200 }],
    },
  ];
  const partIIExpenses: ScheduleFLineModel[] = [
    {
      line: "16",
      label: "Feed",
      irsReference: "Schedule F Part II, Line 16",
      amount: 19600,
      accounts: [{ accountCode: "6160", accountName: "Feed Purchased", amount: 19600 }],
    },
    {
      line: "17",
      label: "Fertilizers and lime",
      irsReference: "Schedule F Part II, Line 17",
      amount: 64200,
      accounts: [{ accountCode: "6170", accountName: "Fertilizers & Lime", amount: 64200 }],
    },
    {
      line: "19",
      label: "Gasoline, fuel, and oil",
      irsReference: "Schedule F Part II, Line 19",
      amount: 24800,
      accounts: [{ accountCode: "6400", accountName: "Fuel & Oil", amount: 24800 }],
    },
    {
      line: "25",
      label: "Repairs and maintenance",
      irsReference: "Schedule F Part II, Line 25",
      amount: 18450,
      accounts: [{ accountCode: "6280", accountName: "Machinery Repairs & Maintenance", amount: 18450 }],
    },
    {
      line: "26",
      label: "Seeds and plants",
      irsReference: "Schedule F Part II, Line 26",
      amount: 49300,
      accounts: [{ accountCode: "6200", accountName: "Seed & Planting", amount: 49300 }],
    },
  ];
  const gross = partIIncome.reduce((s, l) => s + l.amount, 0);
  const exp = partIIExpenses.reduce((s, l) => s + l.amount, 0);
  const net = gross - exp;
  const form4797Dispositions: Form4797LineModel[] = [
    {
      accountCode: "4900",
      accountName: "Raised Breeding Livestock Sales (Held ≥24 mo)",
      formPart: "Form 4797 Part I",
      taxLineHint: "Sec. 1231 Long-Term Capital Gain — Not Subject to SE Tax",
      netAmount: 18500,
    },
  ];
  const form4797Net = 18500;
  return {
    from,
    to,
    basis,
    currency: "USD",
    partIIncome,
    grossFarmIncomeLine9: gross,
    partIIExpenses,
    totalFarmExpensesLine33: exp,
    netFarmProfitLine34: net,
    form4797Dispositions,
    form4797NetTotal: form4797Net,
    totalComprehensiveNetIncome: net + form4797Net,
  };
}

function extractLiveStatements(
  raw: Record<string, unknown> | undefined,
  isAgFarm = false,
): StatementsModel | null {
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
  // C12: Respect backend `income_statement.account_sections?.[code]` first so vertical sums
  // always equal section subtotals (eliminating 5300/6100/6110 misclassification).
  const sectionMap = (income.account_sections ?? {}) as Record<string, string>;
  const hasBackendVariances =
    income.total_variances !== undefined &&
    Math.abs(parseDecimal(income.total_variances as string | number)) > 0;
  const hasBackendFx =
    income.total_fx_gain_loss !== undefined &&
    Math.abs(parseDecimal(income.total_fx_gain_loss as string | number)) > 0;

  const revenue: StatementLine[] = [];
  const cogs: StatementLine[] = [];
  const variances: StatementLine[] = [];
  const opex: StatementLine[] = [];
  const fx: StatementLine[] = [];

  for (const [code, val] of Object.entries(pnlMap)) {
    const amount = parseDecimal(val);
    const name = nameByCode.get(code) ?? `GL Account ${code}`;
    const explicitSection = (sectionMap[code] ?? "").trim().toLowerCase();

    if (explicitSection) {
      if (explicitSection === "revenue") {
        revenue.push({ code, name, amount });
      } else if (explicitSection === "cogs") {
        cogs.push({ code, name, amount });
      } else if (explicitSection === "variance" || explicitSection === "variances") {
        variances.push({ code, name, amount });
      } else if (explicitSection === "fx" || explicitSection === "other_income_expense") {
        fx.push({ code, name, amount: -amount });
      } else {
        opex.push({ code, name, amount });
      }
      continue;
    }

    const acctType = (typeByCode.get(code) ?? "").toLowerCase();
    const stripped = code.replace(/^0+/, "") || code;
    if (acctType.includes("revenue") || code.startsWith("4")) {
      revenue.push({ code, name, amount });
    } else if (stripped === "5300") {
      opex.push({ code, name, amount });
    } else if (LEGACY_VARIANCE_CODES.has(stripped) && hasBackendVariances) {
      variances.push({ code, name, amount });
    } else if (LEGACY_FX_CODES.has(stripped) && hasBackendFx) {
      fx.push({ code, name, amount: -amount });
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
  const baseEquityAccounts: StatementLine[] = Object.entries(
    (bs.equity_accounts as Record<string, string> | undefined) ?? {},
  )
    .map(([code, val]) => ({
      code,
      name: nameByCode.get(code) ?? defaultEquityAccountName(code),
      amount: normalizeZero(parseDecimal(val)),
    }))
    .sort((a, b) => a.code.localeCompare(b.code));
  const currentPeriodNetIncome = normalizeZero(parseDecimal(bs.current_period_net_income as string));
  const totalEquity = normalizeZero(parseDecimal(bs.total_equity as string));
  const rawSeparateRetained =
    bs.retained_earnings !== undefined
      ? normalizeZero(parseDecimal(bs.retained_earnings as string | number))
      : bs.prior_unclosed_net_income !== undefined
        ? normalizeZero(parseDecimal(bs.prior_unclosed_net_income as string | number))
        : null;
  const postedEquitySum = baseEquityAccounts.reduce((s, e) => s + e.amount, 0);
  const equityAccounts = [...baseEquityAccounts];
  if (
    rawSeparateRetained !== null &&
    Math.abs(rawSeparateRetained) > 0.004 &&
    !equityAccounts.some(isRetainedEarningsLine) &&
    Math.abs(postedEquitySum + rawSeparateRetained + currentPeriodNetIncome - totalEquity) <= 0.01
  ) {
    equityAccounts.push({
      code: "3100",
      name: nameByCode.get("3100") ?? "Retained Earnings",
      amount: rawSeparateRetained,
    });
    equityAccounts.sort((a, b) => a.code.localeCompare(b.code));
  }
  const retainedEarningsAccounts = equityAccounts.filter(isRetainedEarningsLine);
  const otherEquityAccounts = equityAccounts.filter((e) => !isRetainedEarningsLine(e));
  const balanceSheetBasis: "cash" | "accrual" =
    parseAccountingBasis(raw.balance_sheet_basis) ??
    parseAccountingBasis(bs.basis) ??
    "accrual";

  // Prefer backend classified balance sheet when present so 2510 Operating LOC lands in Current Liabilities.
  const classified = (raw.balance_sheet_classification ??
    raw.classified_balance_sheet) as Record<string, unknown> | undefined;
  const mapClassified = (list: unknown): StatementLine[] =>
    Array.isArray(list)
      ? (list as Array<Record<string, unknown>>)
          .map((item) => ({
            code: String(item.account_code ?? item.code ?? ""),
            name: String(
              item.account_name ??
                item.name ??
                nameByCode.get(String(item.account_code ?? "")) ??
                `GL Account ${String(item.account_code ?? "")}`,
            ),
            amount: normalizeZero(parseDecimal((item.balance ?? item.amount ?? "0") as string | number)),
          }))
          .filter((l) => l.code.length > 0)
          .sort((a, b) => a.code.localeCompare(b.code))
      : [];

  const isCurrentLocCode = (code: string) => code === "2510" || code === "2310";
  const stripZeroFarmTips = (list: StatementLine[]): StatementLine[] =>
    isAgFarm ? list.filter((l) => !(l.code === "2250" && Math.abs(l.amount) < 0.005)) : list;

  const hasClassifiedAssets =
    classified &&
    (Array.isArray(classified.current_assets) || Array.isArray(classified.long_term_assets));
  const hasClassifiedLiab =
    classified &&
    (Array.isArray(classified.current_liabilities) ||
      Array.isArray(classified.long_term_liabilities));

  const currentAssets = hasClassifiedAssets
    ? mapClassified(classified.current_assets)
    : assetsAll.filter((a) => !a.code.startsWith("15") && !a.code.startsWith("16"));
  const fixedAssets = hasClassifiedAssets
    ? mapClassified(classified.long_term_assets)
    : assetsAll.filter((a) => a.code.startsWith("15") || a.code.startsWith("16"));

  let currentLiabilities = hasClassifiedLiab
    ? mapClassified(classified.current_liabilities)
    : liabilitiesAll.filter(
        (l) => isCurrentLocCode(l.code) || (!l.code.startsWith("25") && !l.code.startsWith("26")),
      );
  let longTermLiabilities = hasClassifiedLiab
    ? mapClassified(classified.long_term_liabilities)
    : liabilitiesAll.filter(
        (l) => !isCurrentLocCode(l.code) && (l.code.startsWith("25") || l.code.startsWith("26")),
      );

  // Guarantee 2510 Operating Line of Credit is never misclassified under Long-Term Liabilities
  const misplacedLoc = longTermLiabilities.filter((l) => isCurrentLocCode(l.code));
  if (misplacedLoc.length > 0) {
    longTermLiabilities = longTermLiabilities.filter((l) => !isCurrentLocCode(l.code));
    const existingCodes = new Set(currentLiabilities.map((l) => l.code));
    currentLiabilities = [
      ...currentLiabilities,
      ...misplacedLoc.filter((l) => !existingCodes.has(l.code)),
    ].sort((a, b) => a.code.localeCompare(b.code));
  }
  currentLiabilities = stripZeroFarmTips(currentLiabilities);
  longTermLiabilities = stripZeroFarmTips(longTermLiabilities);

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

  const totalVariances =
    income.total_variances !== undefined
      ? parseDecimal(income.total_variances as string | number)
      : variances.reduce((s, v) => s + v.amount, 0);
  const totalFxGainLoss =
    income.total_fx_gain_loss !== undefined
      ? parseDecimal(income.total_fx_gain_loss as string | number)
      : fx.reduce((s, f) => s + f.amount, 0);

  return {
    revenue: revenue.sort((a, b) => a.code.localeCompare(b.code)),
    cogs: cogs.sort((a, b) => a.code.localeCompare(b.code)),
    variances: variances.sort((a, b) => a.code.localeCompare(b.code)),
    opex: opex.sort((a, b) => a.code.localeCompare(b.code)),
    fx: fx.sort((a, b) => a.code.localeCompare(b.code)),
    totalRevenue: parseDecimal(income.total_revenue as string),
    totalCogs: parseDecimal(income.total_cogs as string),
    grossMargin: parseDecimal(income.gross_margin as string),
    totalVariances,
    totalOpex: parseDecimal(income.total_opex as string),
    totalFxGainLoss,
    netIncome: parseDecimal(income.net_income as string),
    currentAssets,
    fixedAssets,
    totalAssets: normalizeZero(parseDecimal(bs.total_assets as string)),
    currentLiabilities,
    longTermLiabilities,
    totalLiabilities: normalizeZero(parseDecimal(bs.total_liabilities as string)),
    equityAccounts,
    otherEquityAccounts,
    retainedEarningsAccounts,
    currentPeriodNetIncome,
    totalEquity,
    balanceSheetBasis,
    isBalanced: Boolean(bs.is_balanced),
    cashFlow,
  };
}

function buildDemoStatements(basis: "cash" | "accrual"): StatementsModel {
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
  const retainedEarningsAccounts = equityAccounts.filter(isRetainedEarningsLine);
  const otherEquityAccounts = equityAccounts.filter((e) => !isRetainedEarningsLine(e));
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
    variances: [],
    opex,
    fx: [],
    totalRevenue,
    totalCogs,
    grossMargin,
    totalVariances: 0,
    totalOpex,
    totalFxGainLoss: 0,
    netIncome,
    currentAssets,
    fixedAssets,
    totalAssets,
    currentLiabilities,
    longTermLiabilities,
    totalLiabilities,
    equityAccounts,
    otherEquityAccounts,
    retainedEarningsAccounts,
    currentPeriodNetIncome: netIncome,
    totalEquity,
    balanceSheetBasis: basis,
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
    const hasQty = rec.physical_qty !== null && rec.physical_qty !== undefined && rec.physical_qty !== "";
    const hasAvg =
      rec.avg_price_per_unit !== null &&
      rec.avg_price_per_unit !== undefined &&
      rec.avg_price_per_unit !== "";
    const hasAcres = rec.acres !== null && rec.acres !== undefined && rec.acres !== "";
    const hasRevPerAcre =
      rec.revenue_per_acre !== null &&
      rec.revenue_per_acre !== undefined &&
      rec.revenue_per_acre !== "";
    const hasExpPerAcre =
      rec.expense_per_acre !== null &&
      rec.expense_per_acre !== undefined &&
      rec.expense_per_acre !== "";
    const hasNetPerAcre =
      rec.net_per_acre !== null &&
      rec.net_per_acre !== undefined &&
      rec.net_per_acre !== "";
    return {
      dimension: String(rec.dimension_value ?? rec.dimension ?? "Unassigned"),
      revenue: parseDecimal(rec.total_revenue as string),
      cogs: parseDecimal(rec.total_cogs as string),
      grossMargin: parseDecimal(rec.gross_margin as string),
      opex: parseDecimal((rec.total_operating_expenses ?? rec.total_opex) as string),
      netIncome: parseDecimal(rec.net_income as string),
      physicalQty: hasQty ? parseDecimal(rec.physical_qty as string | number) : null,
      physicalUnit: typeof rec.physical_unit === "string" ? rec.physical_unit : null,
      avgPricePerUnit: hasAvg ? parseDecimal(rec.avg_price_per_unit as string | number) : null,
      acres: hasAcres ? parseDecimal(rec.acres as string | number) : null,
      revenuePerAcre: hasRevPerAcre ? parseDecimal(rec.revenue_per_acre as string | number) : null,
      expensePerAcre: hasExpPerAcre ? parseDecimal(rec.expense_per_acre as string | number) : null,
      netPerAcre: hasNetPerAcre ? parseDecimal(rec.net_per_acre as string | number) : null,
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

function defaultPeriodYm(): string {
  const d = new Date();
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}`;
}

function makeEmptyJeLines(defaultDebitAccount = "6320"): ManualJeLineDraft[] {
  return [
    { id: "l-1", account: defaultDebitAccount, debit: "", credit: "", memo: "", costCenter: "", dimKey: "enterprise", dimVal: "" },
    { id: "l-2", account: "1100", debit: "", credit: "", memo: "", costCenter: "", dimKey: "enterprise", dimVal: "" },
  ];
}

function summarizeDynamicCellValue(key: string, value: unknown): string {
  if (value === null || value === undefined || value === "") return "—";
  if (Array.isArray(value)) {
    if (value.length === 0) return "0 items";
    if (key === "period_rules") {
      return `${value.length} period rules`;
    }
    if (key === "lines") {
      const first = value[0] as Record<string, unknown> | undefined;
      if (first && typeof first === "object" && first.amount !== undefined) {
        const ccy = first.currency ? `${String(first.currency)} ` : "";
        const dir = first.direction ? ` (${String(first.direction)})` : "";
        return `${value.length} line${value.length === 1 ? "" : "s"} · ${ccy}${String(first.amount)}${dir}`;
      }
      return `${value.length} line${value.length === 1 ? "" : "s"}`;
    }
    return `${value.length} item${value.length === 1 ? "" : "s"}`;
  }
  if (typeof value === "object") {
    const entries = Object.entries(value as Record<string, unknown>);
    if (entries.length === 0) return "—";
    return entries
      .slice(0, 3)
      .map(([k, v]) => `${k}=${String(v ?? "")}`)
      .join(", ");
  }
  return String(value);
}

function renderDynamicRecordTable(
  rows: Array<Record<string, unknown>>,
  emptyLabel: string,
  maxCols = 10,
) {
  if (rows.length === 0) {
    return (
      <div style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)", padding: "12px 14px" }}>
        {emptyLabel}
      </div>
    );
  }
  const allKeys = Array.from(new Set(rows.flatMap((r) => Object.keys(r))));
  const isComplexKey = (k: string) =>
    rows.some((r) => {
      const v = r[k];
      return v !== null && typeof v === "object";
    });
  const scalarKeys = allKeys.filter((k) => !isComplexKey(k));
  const complexKeys = allKeys.filter((k) => isComplexKey(k));
  const keys = [...scalarKeys, ...complexKeys].slice(0, maxCols);
  return (
    <div className="table-wrap">
      <table className="data-table">
        <thead>
          <tr>
            {keys.map((k) => (
              <th key={k} className="mono">{k}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((row, idx) => (
            <tr key={idx}>
              {keys.map((k) => {
                const display = summarizeDynamicCellValue(k, row[k]);
                return (
                  <td key={k} className="mono" style={{ fontSize: "var(--text-xs)" }}>
                    {display}
                  </td>
                );
              })}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function ReportsCpaView() {
  const appState = useAppState();
  const {
    activeTenant,
    tenants,
    isLiveServerConnected,
    liveAuthenticated,
    authUser,
    setAuthModalOpen,
    inspect,
    pushToast,
    reportApiError,
  } = appState;
  const caps = useCapabilities();
  const queryClient = useQueryClient();
  const isBkqTenant = isHanaSandboxTenant(activeTenant);

  const ctxHanaMeta = (appState as { hanaMeta?: HanaTenantMeta | null }).hanaMeta;
  const hanaCoverageProbe = useQuery({
    queryKey: ["hana-coverage", activeTenant],
    queryFn: () => bomcadApi.getHanaCoverage(activeTenant),
    enabled: liveAuthenticated && ctxHanaMeta === undefined,
    retry: false,
  });

  const activeTenantObj = tenants.find((t) => t.slug === activeTenant);
  const activeCompany = activeTenantObj?.companies?.[0];
  const liveHanaActive =
    ctxHanaMeta !== undefined
      ? Boolean(ctxHanaMeta?.active)
      : Boolean(activeTenantObj?.has_hana_sandbox) || isHanaActiveFromCoverage(hanaCoverageProbe.data);

  const profileConfig = getProfileConfig(activeTenantObj?.business_profile, {
    isLive: isLiveServerConnected,
    hasHanaSandbox: liveHanaActive,
    isOfflineHanaTenant: isBkqTenant,
  });
  const isAgFarm = profileConfig.profile === "ag_farm";
  const showHanaTab = profileConfig.showHanaTabs;

  const [basis, setBasis] = useState<"accrual" | "cash">(() => (isAgFarm ? "cash" : "accrual"));
  const [taxInfoOpen, setTaxInfoOpen] = useState(false);
  type ReportTabId =
    | "pnl"
    | "schedule-f"
    | "balance-sheet"
    | "chart-of-accounts"
    | "general-ledger"
    | "dimension"
    | "cash-flow"
    | "cash-accrual-bridge"
    | "trial-balance"
    | "cpa-close"
    | "hana-finance";
  const mapReportTabHint = (raw: string | null): ReportTabId | null => {
    if (!raw) return null;
    const norm = raw.trim().toLowerCase();
    if (norm === "coa" || norm === "chart-of-accounts" || norm === "fs00") {
      return "chart-of-accounts";
    }
    if (norm === "schedule-f" || norm === "schedule_f" || norm === "schedf") return "schedule-f";
    if (norm === "gl" || norm === "general-ledger") return "general-ledger";
    if (norm === "cpa-close" || norm === "close" || norm === "ob52" || norm === "fb50") {
      return "cpa-close";
    }
    if (norm === "balance-sheet" || norm === "bs") return "balance-sheet";
    if (norm === "pnl" || norm === "income-statement") return "pnl";
    if (norm === "dimension" || norm === "enterprise") return "dimension";
    if (norm === "cash-flow") return "cash-flow";
    if (norm === "cash-accrual-bridge" || norm === "bridge") return "cash-accrual-bridge";
    if (norm === "trial-balance" || norm === "tb") return "trial-balance";
    return null;
  };

  const [reportTab, setReportTab] = useState<ReportTabId>(() => {
    const requested = mapReportTabHint(consumeNavHint("bomcad.books.reportsTab"));
    if (requested) return requested;
    return isBkqTenant && showHanaTab ? "hana-finance" : "pnl";
  });
  const [glAccountFilter, setGlAccountFilter] = useState("");
  const [dimensionKey, setDimensionKey] = useState("enterprise");
  const currentCalendarYear = new Date().getFullYear();
  const priorTaxYear = currentCalendarYear - 1;
  type TaxYearChoice = "prior" | "current" | "ytd" | "all";
  const [taxYearChoice, setTaxYearChoice] = useState<TaxYearChoice>("ytd");
  const [fromDate, setFromDate] = useState(yearStartIsoDate);
  const [toDate, setToDate] = useState(todayIsoDate);
  const [downloadingZip, setDownloadingZip] = useState(false);
  const [downloadingBackup, setDownloadingBackup] = useState(false);
  const [extendedZip, setExtendedZip] = useState<boolean>(() => isAgFarm);
  const [cpaImportPeriod13, setCpaImportPeriod13] = useState(false);

  const handleSelectTaxYear = (choice: TaxYearChoice) => {
    setTaxYearChoice(choice);
    if (choice === "prior") {
      setFromDate(`${priorTaxYear}-01-01`);
      setToDate(`${priorTaxYear}-12-31`);
    } else if (choice === "current") {
      setFromDate(`${currentCalendarYear}-01-01`);
      setToDate(`${currentCalendarYear}-12-31`);
    } else if (choice === "ytd") {
      setFromDate(yearStartIsoDate());
      setToDate(todayIsoDate());
    } else {
      setFromDate("2000-01-01");
      setToDate(todayIsoDate());
    }
  };

  const effectiveTaxYear: number | undefined =
    taxYearChoice === "prior"
      ? priorTaxYear
      : taxYearChoice === "current"
        ? currentCalendarYear
        : taxYearChoice === "ytd"
          ? Number(toDate.slice(0, 4)) || currentCalendarYear
          : undefined;

  // Enterprise Acres inline edit state
  const [editingAcresKey, setEditingAcresKey] = useState<string | null>(null);
  const [editingAcresVal, setEditingAcresVal] = useState("");
  const [savingAcresKey, setSavingAcresKey] = useState<string | null>(null);

  // Tax-year lock & Backup restore confirmation state
  const [lockingTaxYear, setLockingTaxYear] = useState(false);
  const [pendingRestoreFile, setPendingRestoreFile] = useState<File | null>(null);
  const [restoringBackup, setRestoringBackup] = useState(false);

  useEffect(() => {
    setBasis(isAgFarm ? "cash" : "accrual");
    setExtendedZip(isAgFarm);
  }, [activeTenant, isAgFarm]);

  // Bookkeeper & Controller Close Drawers
  const [manualJeOpen, setManualJeOpen] = useState(false);
  const [jeDate, setJeDate] = useState(todayIsoDate);
  const [jeReference, setJeReference] = useState("");
  const [jeMemo, setJeMemo] = useState("");
  const [jePeriod13, setJePeriod13] = useState(false);
  const [jeLines, setJeLines] = useState<ManualJeLineDraft[]>(() =>
    makeEmptyJeLines(isAgFarm ? "6280" : "6320"),
  );
  const [submittingJe, setSubmittingJe] = useState(false);

  const [reverseJeOpen, setReverseJeOpen] = useState(false);
  const [reverseEntryId, setReverseEntryId] = useState("");
  const [reverseDate, setReverseDate] = useState(todayIsoDate);
  const [reverseReason, setReverseReason] = useState("");
  const [submittingReverse, setSubmittingReverse] = useState(false);

  const [periodCloseOpen, setPeriodCloseOpen] = useState(false);
  const [periodAction, setPeriodAction] = useState<"close" | "reopen">("close");
  const [periodYm, setPeriodYm] = useState(defaultPeriodYm);
  const [requireBankRecon, setRequireBankRecon] = useState(false);
  const [reopenReason, setReopenReason] = useState("");
  const [submittingPeriod, setSubmittingPeriod] = useState(false);
  const [periodResult, setPeriodResult] = useState<Record<string, unknown> | null>(null);

  const [consolidationOpen, setConsolidationOpen] = useState(false);
  const [consolSlugs, setConsolSlugs] = useState<string[]>([activeTenant]);
  const [consolAsOf, setConsolAsOf] = useState(todayIsoDate);
  const [consolCurrency, setConsolCurrency] = useState("USD");
  const [consolFxFrom, setConsolFxFrom] = useState("");
  const [consolFxRate, setConsolFxRate] = useState("");
  const [submittingConsol, setSubmittingConsol] = useState(false);
  const [consolResult, setConsolResult] = useState<Record<string, unknown> | null>(null);

  // HANA Dynamic Controls (ZERO hardcoded "2000" / "2026-06-15" when live!)
  const [selectedHanaCompany, setSelectedHanaCompany] = useState<string>("");
  const [hanaAsOfDate, setHanaAsOfDate] = useState<string>("");
  const [hanaLedger, setHanaLedger] = useState<"0L" | "2L" | "compare">("0L");
  const [hanaSubView, setHanaSubView] = useState<
    "ledgers" | "fbl1n" | "mrbr" | "controlling" | "treasury" | "change-audit"
  >("ledgers");
  const [openItemsKind, setOpenItemsKind] = useState<"fbl1n" | "fbl5n">("fbl1n");
  const [coSliceFilter, setCoSliceFilter] = useState<string>("all");
  const [auditTableFilter, setAuditTableFilter] = useState<string>("");
  const [showCustomDates, setShowCustomDates] = useState(false);
  const [hideZeroScheduleFLines, setHideZeroScheduleFLines] = useState(false);

  useNavHintListener(() => {
    const raw = consumeNavHint("bomcad.books.reportsTab");
    const mapped = mapReportTabHint(raw);
    if (mapped) {
      setReportTab(mapped);
      if (raw?.trim().toLowerCase() === "fb50") {
        setManualJeOpen(true);
      }
    }
  });

  const prevTenantRef = useRef(activeTenant);

  useEffect(() => {
    if (prevTenantRef.current === activeTenant) return;
    prevTenantRef.current = activeTenant;
    const requestedTab = mapReportTabHint(consumeNavHint("bomcad.books.reportsTab"));
    setReportTab(requestedTab ?? (isHanaSandboxTenant(activeTenant) ? "hana-finance" : "pnl"));
    setGlAccountFilter("");
    setConsolSlugs([activeTenant]);
    setConsolResult(null);
    setSelectedHanaCompany("");
    setHanaAsOfDate("");
    setCoSliceFilter("all");
  }, [activeTenant]);

  useEffect(() => {
    if (!showHanaTab && reportTab === "hana-finance") {
      setReportTab("pnl");
    }
  }, [showHanaTab, reportTab]);

  // Dynamic HANA company / plant / as-of resolution
  const hanaAvailableCompanies = useMemo<string[]>(() => {
    if (!isLiveServerConnected) return ["1000", "2000", "3000"];
    const set = new Set<string>();
    for (const c of ctxHanaMeta?.companies ?? []) {
      if (c.trim()) set.add(c.trim());
    }
    for (const c of activeTenantObj?.companies ?? []) {
      if (c.trim()) set.add(c.trim());
    }
    return Array.from(set);
  }, [activeTenantObj?.companies, ctxHanaMeta?.companies, isLiveServerConnected]);

  const effectiveHanaCompany = useMemo(() => {
    if (!isLiveServerConnected) return selectedHanaCompany || "2000";
    if (selectedHanaCompany) return selectedHanaCompany;
    return hanaAvailableCompanies[0] ?? "";
  }, [hanaAvailableCompanies, isLiveServerConnected, selectedHanaCompany]);

  const effectiveHanaAsOf = useMemo(() => {
    if (!isLiveServerConnected) return hanaAsOfDate || "2026-06-15";
    return hanaAsOfDate || ctxHanaMeta?.asOfDate || toDate;
  }, [ctxHanaMeta?.asOfDate, hanaAsOfDate, isLiveServerConnected, toDate]);

  const accountsQuery = useQuery({
    queryKey: ["master-accounts", activeTenant, activeCompany],
    queryFn: () => bomcadApi.listAccounts(activeTenant, activeCompany),
    enabled: liveAuthenticated && manualJeOpen,
    retry: false,
  });

  const defaultJeDebitAccount = useMemo(() => {
    const has6280 = (accountsQuery.data?.accounts ?? []).some(
      (acct) => String(acct.code ?? "") === "6280",
    );
    return isAgFarm || has6280 ? "6280" : "6320";
  }, [accountsQuery.data, isAgFarm]);

  useEffect(() => {
    setJeLines((prev) => {
      if (
        prev.length === 2 &&
        prev[0].id === "l-1" &&
        prev[0].debit === "" &&
        prev[0].credit === "" &&
        prev[1].debit === "" &&
        prev[1].credit === "" &&
        (prev[0].account === "6320" || prev[0].account === "6280") &&
        prev[0].account !== defaultJeDebitAccount
      ) {
        return [{ ...prev[0], account: defaultJeDebitAccount }, prev[1]];
      }
      return prev;
    });
  }, [activeTenant, defaultJeDebitAccount]);

  const statementsQuery = useQuery({
    queryKey: ["statements", activeTenant, basis, fromDate, toDate],
    queryFn: () => bomcadApi.getStatements(activeTenant, { basis, from: fromDate, to: toDate }),
    enabled: liveAuthenticated && reportTab !== "hana-finance",
    retry: false,
  });

  const scheduleFTaxYear =
    effectiveTaxYear !== undefined &&
    (!fromDate || fromDate.startsWith(`${effectiveTaxYear}-`)) &&
    (!toDate || toDate.startsWith(`${effectiveTaxYear}-`))
      ? effectiveTaxYear
      : undefined;

  const scheduleFQuery = useQuery({
    queryKey: ["schedule-f", activeTenant, fromDate, toDate, scheduleFTaxYear ?? "all", basis],
    queryFn: () =>
      bomcadApi.getScheduleF(activeTenant, {
        ...(fromDate ? { from: fromDate } : {}),
        ...(toDate ? { to: toDate } : {}),
        ...(scheduleFTaxYear !== undefined ? { tax_year: scheduleFTaxYear } : {}),
        basis,
      }),
    enabled: liveAuthenticated && reportTab === "schedule-f",
    retry: false,
  });

  const bridgeAccrualQuery = useQuery({
    queryKey: ["statements", activeTenant, "accrual", fromDate, toDate],
    queryFn: () =>
      bomcadApi.getStatements(activeTenant, { basis: "accrual", from: fromDate, to: toDate }),
    enabled: liveAuthenticated && reportTab === "cash-accrual-bridge",
    retry: false,
  });

  const bridgeCashQuery = useQuery({
    queryKey: ["statements", activeTenant, "cash", fromDate, toDate],
    queryFn: () =>
      bomcadApi.getStatements(activeTenant, { basis: "cash", from: fromDate, to: toDate }),
    enabled: liveAuthenticated && reportTab === "cash-accrual-bridge",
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
    enabled: liveAuthenticated && reportTab !== "hana-finance",
    retry: false,
  });

  const trialBalanceQuery = useQuery({
    queryKey: ["trial-balance", activeTenant, toDate],
    queryFn: () => bomcadApi.getTrialBalance(activeTenant, { as_of: toDate }),
    enabled: liveAuthenticated && reportTab !== "hana-finance",
    retry: false,
  });

  const enterpriseAcresQuery = useQuery({
    queryKey: ["ag-enterprise-acres", activeTenant],
    queryFn: () => bomcadApi.listEnterpriseAcres(activeTenant, activeTenantObj?.companies?.[0]),
    enabled: liveAuthenticated && reportTab === "dimension" && dimensionKey === "enterprise",
    retry: false,
  });

  const closedPeriodsQuery = useQuery({
    queryKey: ["books-closed-periods", activeTenant],
    queryFn: () => bomcadApi.listClosedPeriods(activeTenant, activeTenantObj?.companies?.[0]),
    enabled: liveAuthenticated && reportTab === "cpa-close",
    retry: false,
  });

  const enterpriseAcresMap = useMemo(() => {
    const map = new Map<string, number>();
    const raw = enterpriseAcresQuery.data;
    const list = Array.isArray(raw) ? raw : [];
    for (const rec of list) {
      if (!rec || typeof rec.enterprise !== "string") continue;
      const val = parseDecimal(rec.acres);
      if (val > 0) map.set(rec.enterprise.trim().toLowerCase(), val);
    }
    return map;
  }, [enterpriseAcresQuery.data]);

  const closedPeriods = useMemo<string[]>(() => {
    const raw = closedPeriodsQuery.data;
    return Array.isArray(raw) ? raw.map(String).sort().reverse() : [];
  }, [closedPeriodsQuery.data]);

  // 100% LIVE HANA Finance Queries (dynamic company/as_of — NEVER hardcoded "2000"!)
  const hanaLedgersQuery = useQuery({
    queryKey: ["hana-finance-ledgers", activeTenant, effectiveHanaCompany, hanaLedger, effectiveHanaAsOf],
    queryFn: () =>
      bomcadApi.getHanaFinanceLedgers(activeTenant, {
        ...(effectiveHanaCompany ? { company: effectiveHanaCompany } : {}),
        ledger: hanaLedger,
        ...(effectiveHanaAsOf ? { as_of: effectiveHanaAsOf } : {}),
      }),
    enabled: liveAuthenticated && showHanaTab && reportTab === "hana-finance",
    retry: false,
  });

  const hanaGrIrQuery = useQuery({
    queryKey: ["hana-finance-grir", activeTenant, effectiveHanaCompany],
    queryFn: () =>
      bomcadApi.getHanaFinanceGrIr(activeTenant, {
        ...(effectiveHanaCompany ? { company: effectiveHanaCompany } : {}),
      }),
    enabled: liveAuthenticated && showHanaTab && reportTab === "hana-finance",
    retry: false,
  });

  const hanaControllingQuery = useQuery({
    queryKey: ["hana-finance-controlling", activeTenant, effectiveHanaCompany],
    queryFn: () =>
      bomcadApi.getHanaFinanceControlling(activeTenant, {
        ...(effectiveHanaCompany ? { company: effectiveHanaCompany } : {}),
      }),
    enabled: liveAuthenticated && showHanaTab && reportTab === "hana-finance",
    retry: false,
  });

  const hanaTreasuryQuery = useQuery({
    queryKey: ["hana-finance-treasury", activeTenant, effectiveHanaCompany],
    queryFn: () =>
      bomcadApi.getHanaTreasury(activeTenant, {
        ...(effectiveHanaCompany ? { company: effectiveHanaCompany } : {}),
      }),
    enabled:
      liveAuthenticated &&
      showHanaTab &&
      reportTab === "hana-finance" &&
      hanaSubView === "treasury",
    retry: false,
  });

  const hanaChangeAuditQuery = useQuery({
    queryKey: ["hana-finance-change-audit", activeTenant, effectiveHanaCompany, auditTableFilter],
    queryFn: () =>
      bomcadApi.getHanaChangeAudit(activeTenant, {
        ...(effectiveHanaCompany ? { company: effectiveHanaCompany } : {}),
        ...(auditTableFilter.trim() ? { table: auditTableFilter.trim() } : {}),
        limit: 100,
      }),
    enabled:
      liveAuthenticated &&
      showHanaTab &&
      reportTab === "hana-finance" &&
      hanaSubView === "change-audit",
    retry: false,
  });

  useQueryErrorToast("Financial statements query", statementsQuery.error, liveAuthenticated && reportTab !== "hana-finance");
  useQueryErrorToast("Dimension P&L query", dimensionPnlQuery.error, liveAuthenticated && reportTab === "dimension");
  useQueryErrorToast("Trial balance query", trialBalanceQuery.error, liveAuthenticated && reportTab === "trial-balance");
  useQueryErrorToast("HANA dual-ledger query", hanaLedgersQuery.error, liveAuthenticated && showHanaTab && reportTab === "hana-finance");
  useQueryErrorToast("HANA GR/IR & MRBR query", hanaGrIrQuery.error, liveAuthenticated && showHanaTab && reportTab === "hana-finance");
  useQueryErrorToast("HANA controlling query", hanaControllingQuery.error, liveAuthenticated && showHanaTab && reportTab === "hana-finance");
  useQueryErrorToast("HANA treasury query", hanaTreasuryQuery.error, liveAuthenticated && showHanaTab && reportTab === "hana-finance" && hanaSubView === "treasury");
  useQueryErrorToast("HANA change audit query", hanaChangeAuditQuery.error, liveAuthenticated && showHanaTab && reportTab === "hana-finance" && hanaSubView === "change-audit");

  // Enrich company dropdown with any companies returned by live consolidation entities
  const hanaCompanyOptions = useMemo<string[]>(() => {
    const set = new Set<string>(hanaAvailableCompanies);
    const live = hanaLedgersQuery.data as Record<string, unknown> | undefined;
    if (live?.company && typeof live.company === "string") set.add(live.company);
    const consol = live?.consolidation as { entities?: Array<{ company?: string }> } | undefined;
    for (const ent of consol?.entities ?? []) {
      if (ent.company) set.add(ent.company);
    }
    return Array.from(set);
  }, [hanaAvailableCompanies, hanaLedgersQuery.data]);

  const hanaMandtLabel = isLiveServerConnected ? ctxHanaMeta?.mandt || "—" : "100";

  // Live HANA Functional & Group Currencies (ZERO hardcoded € / $ when live!)
  const hanaFunctionalCurrency = useMemo(() => {
    if (!isLiveServerConnected) return "EUR";
    const live = hanaLedgersQuery.data as Record<string, unknown> | undefined;
    const comp = live?.ledger_comparison as Record<string, unknown> | undefined;
    return safeCurrency(live?.functional_currency ?? comp?.functional_currency, "EUR");
  }, [hanaLedgersQuery.data, isLiveServerConnected]);

  const hanaGroupCurrency = useMemo(() => {
    if (!isLiveServerConnected) return "USD";
    const live = hanaLedgersQuery.data as Record<string, unknown> | undefined;
    const comp = live?.ledger_comparison as Record<string, unknown> | undefined;
    const consol = live?.consolidation as Record<string, unknown> | undefined;
    return safeCurrency(comp?.group_currency ?? consol?.reporting_currency, "USD");
  }, [hanaLedgersQuery.data, isLiveServerConnected]);

  const activeHanaCompanyLabel = useMemo(() => {
    if (!isLiveServerConnected) return "BK-DE (2000 · EUR)";
    const live = hanaLedgersQuery.data as Record<string, unknown> | undefined;
    const co = String(live?.company ?? effectiveHanaCompany ?? "Company");
    return `${co} · ${hanaFunctionalCurrency}`;
  }, [effectiveHanaCompany, hanaFunctionalCurrency, hanaLedgersQuery.data, isLiveServerConnected]);

  // 1. Live HANA Dual-Ledger TB Rows (ZERO BKQ fallback when live!)
  const hanaLedgerRows = useMemo(() => {
    if (!isLiveServerConnected) {
      return BKQ_DE_DUAL_LEDGER_ACCOUNTS;
    }
    const live = hanaLedgersQuery.data as Record<string, unknown> | undefined;
    if (!live) return [];
    if (Array.isArray(live.comparison) && live.comparison.length > 0) {
      return (live.comparison as Array<Record<string, unknown>>).map((row) => ({
        racct: String(row.racct ?? row.account_display ?? row.account ?? ""),
        name: String(row.name ?? row.account_name ?? `GL ${String(row.racct ?? row.account ?? "")}`),
        type: String(row.account_type ?? "Account"),
        ledger0lHsl: parseDecimal(row.ledger_0l_hsl as string | number),
        ledger2lHsl: parseDecimal(row.ledger_2l_hsl as string | number),
        ledger0lKsl: parseDecimal(row.ledger_0l_ksl as string | number),
        ledger2lKsl: parseDecimal(row.ledger_2l_ksl as string | number),
        docRef: String(row.doc_ref ?? row.belnr ?? "ACDOCA"),
        note: String(row.note ?? "Live HANA ACDOCA"),
      }));
    }
    const lc = live.ledger_comparison as { accounts?: Array<Record<string, unknown>> } | undefined;
    if (Array.isArray(lc?.accounts)) {
      return lc.accounts.map((row) => ({
        racct: String(row.account_display ?? row.account ?? ""),
        name: String(row.name ?? `GL ${String(row.account ?? "")}`),
        type: String(row.account_type ?? "Account"),
        ledger0lHsl: parseDecimal(row.leading_hsl as string | number),
        ledger2lHsl: parseDecimal(row.parallel_hsl as string | number),
        ledger0lKsl: parseDecimal(row.leading_ksl as string | number),
        ledger2lKsl: parseDecimal(row.parallel_ksl as string | number),
        docRef: "ACDOCA",
        note: row.has_difference ? "0L vs 2L treatment delta" : "Matched across 0L and 2L",
      }));
    }
    return [];
  }, [hanaLedgersQuery.data, isLiveServerConnected]);

  const hanaLedgerTotals = useMemo(() => {
    const pickHsl = (row: { ledger0lHsl: number; ledger2lHsl: number }) =>
      hanaLedger === "2L" ? row.ledger2lHsl : row.ledger0lHsl;
    const pickKsl = (row: { ledger0lKsl: number; ledger2lKsl: number }) =>
      hanaLedger === "2L" ? row.ledger2lKsl : row.ledger0lKsl;

    let drHsl = 0;
    let crHsl = 0;
    let drKsl = 0;
    let crKsl = 0;
    for (const r of hanaLedgerRows) {
      const h = pickHsl(r);
      const k = pickKsl(r);
      if (h > 0) drHsl += h;
      else crHsl += Math.abs(h);
      if (k > 0) drKsl += k;
      else crKsl += Math.abs(k);
    }
    return {
      drHsl,
      crHsl,
      deltaHsl: Math.abs(drHsl - crHsl),
      drKsl,
      crKsl,
      deltaKsl: Math.abs(drKsl - crKsl),
    };
  }, [hanaLedger, hanaLedgerRows]);

  // 2. Live HANA Consolidated Balance Sheet (ZERO BKQ fallback when live!)
  const liveHanaConsolidation = useMemo(() => {
    if (!isLiveServerConnected) return null;
    const live = hanaLedgersQuery.data as Record<string, unknown> | undefined;
    const consol = live?.consolidation as Record<string, unknown> | undefined;
    if (!consol) return null;
    const bs = (consol.balance_sheet ?? {}) as Record<string, unknown>;
    const isObj = (consol.income_statement ?? {}) as Record<string, unknown>;
    const repCcy = safeCurrency(consol.reporting_currency ?? bs.reporting_currency, hanaGroupCurrency);
    const entities = Array.isArray(consol.entities)
      ? (consol.entities as Array<Record<string, unknown>>).map((e) => String(e.company ?? ""))
      : [];
    const elims = Array.isArray(consol.eliminations)
      ? (consol.eliminations as Array<Record<string, unknown>>)
      : [];
    const icProfitElims = Array.isArray(consol.unrealized_ic_profit_eliminations)
      ? (consol.unrealized_ic_profit_eliminations as Array<Record<string, unknown>>)
      : [];
    const icProfitTotal = icProfitElims.reduce(
      (sum, e) => sum + parseDecimal(e.eliminated_amount as string | number),
      0,
    );
    return {
      reportingCurrency: repCcy,
      entities,
      totalAssets: parseDecimal(bs.total_assets as string | number),
      totalLiabilities: parseDecimal(bs.total_liabilities as string | number),
      totalEquity: parseDecimal(bs.total_equity as string | number),
      ctaTotal: parseDecimal(bs.cta_total as string | number),
      balanceDiff: parseDecimal(bs.balance_difference as string | number),
      isBalanced: Boolean(bs.is_balanced ?? true),
      icRevElim: parseDecimal(isObj.intercompany_revenue_eliminated as string | number),
      icArApElim: parseDecimal(bs.intercompany_arap_eliminated as string | number),
      icProfitTotal,
      eliminationsCount: elims.length,
      icProfitElims,
    };
  }, [hanaGroupCurrency, hanaLedgersQuery.data, isLiveServerConnected]);

  // 3. Live HANA FBL1N / FBL5N Open Items (ZERO BKQ fallback when live!)
  const liveOpenItemsReport = useMemo(() => {
    if (!isLiveServerConnected) return null;
    const live = hanaLedgersQuery.data as Record<string, unknown> | undefined;
    if (!live) return null;
    const raw = (openItemsKind === "fbl5n" ? live.open_items_fbl5n : live.open_items_fbl1n) as
      | Record<string, unknown>
      | undefined;
    if (!raw) return null;
    const fnCcy = safeCurrency(raw.functional_currency, hanaFunctionalCurrency);
    const items = Array.isArray(raw.items)
      ? (raw.items as Array<Record<string, unknown>>).map((it) => ({
          entryId: String(it.entry_id ?? ""),
          belnr: String(it.document_number ?? ""),
          buzei: String(it.line_item ?? ""),
          blart: String(it.doc_type ?? "KR"),
          budat: String(it.posting_date ?? ""),
          party: String(it.party_id ?? it.account ?? "—"),
          account: String(it.account ?? ""),
          status: String(it.status ?? "open").toLowerCase(),
          augbl: it.clearing_doc ? String(it.clearing_doc) : "",
          augdt: it.clearing_date ? String(it.clearing_date) : "",
          rebzg: it.residual_ref ? String(it.residual_ref) : "",
          txCurrency: safeCurrency(it.tx_currency, fnCcy),
          txAmount: parseDecimal(it.tx_amount as string | number),
          fnCurrency: safeCurrency(it.functional_currency, fnCcy),
          fnAmount: parseDecimal(it.functional_amount as string | number),
          grpCurrency: it.group_currency ? safeCurrency(it.group_currency, hanaGroupCurrency) : hanaGroupCurrency,
          grpAmount: it.group_amount !== undefined && it.group_amount !== null
            ? parseDecimal(it.group_amount as string | number)
            : null,
          daysOpen: Number(it.days_open ?? 0),
          memo: String(it.memo ?? ""),
        }))
      : [];
    return {
      company: String(raw.company ?? effectiveHanaCompany),
      functionalCurrency: fnCcy,
      items,
      openCount: Number(raw.open_count ?? 0),
      residualCount: Number(raw.residual_count ?? 0),
      clearedCount: Number(raw.cleared_count ?? 0),
      totalOpenFn: parseDecimal(raw.total_open_functional as string | number),
      totalResidualFn: parseDecimal(raw.total_residual_functional as string | number),
      reconcilesToGl: Boolean(raw.reconciles_to_gl ?? true),
      reconciliationDelta: parseDecimal(raw.reconciliation_delta as string | number),
    };
  }, [effectiveHanaCompany, hanaFunctionalCurrency, hanaGroupCurrency, hanaLedgersQuery.data, isLiveServerConnected, openItemsKind]);

  // 4. Live HANA MRBR & WRX GR/IR (ZERO BKQ fallback when live!)
  const liveMrbrAndWrx = useMemo(() => {
    if (!isLiveServerConnected) return null;
    const live = hanaGrIrQuery.data as Record<string, unknown> | undefined;
    if (!live) return null;
    const invoices = Array.isArray(live.miro_blocked_invoices)
      ? (live.miro_blocked_invoices as Array<Record<string, unknown>>).map((inv) => {
          const ccy = safeCurrency(inv.waers, hanaFunctionalCurrency);
          const lines = Array.isArray(inv.lines)
            ? (inv.lines as Array<Record<string, unknown>>).map((l) => {
                const reasons = Array.isArray(l.block_reasons)
                  ? l.block_reasons.map((r) => String(r)).join(", ")
                  : [l.spgrp ? "SPGRP" : "", l.spgrm ? "SPGRM" : ""].filter(Boolean).join(", ");
                return {
                  buzei: String(l.buzei ?? ""),
                  ebeln: String(l.ebeln ?? ""),
                  ebelp: String(l.ebelp ?? ""),
                  matnr: String(l.matnr ?? ""),
                  invoicedQty: String(l.invoiced_qty ?? "0"),
                  grQty: String(l.gr_received_qty ?? "0"),
                  poPrice: formatMoney(l.po_unit_price as string | number, ccy),
                  invPrice: formatMoney(l.invoiced_unit_price as string | number, ccy),
                  reasons: reasons || "BLOCKED",
                  priceVariance: formatMoney(l.price_variance_amount as string | number, ccy),
                  qtyVariance: formatMoney(l.qty_variance_value as string | number, ccy),
                };
              })
            : [];
          return {
            belnr: String(inv.belnr ?? ""),
            bukrs: String(inv.bukrs ?? effectiveHanaCompany),
            lifnr: String(inv.lifnr ?? ""),
            vendorName: String(inv.vendor_name ?? inv.lifnr ?? "Vendor"),
            rbstat: String(inv.rbstat ?? ""),
            zlspr: String(inv.zlspr ?? ""),
            currency: ccy,
            hasPriceBlock: Boolean(inv.has_price_block),
            hasQtyBlock: Boolean(inv.has_qty_block),
            lines,
          };
        })
      : [];

    const aging = (live.gr_ir_aging ?? {}) as Record<string, unknown>;
    const agingCcy = safeCurrency(aging.functional_currency, hanaFunctionalCurrency);
    const openPoLines = Array.isArray(aging.open_po_lines)
      ? (aging.open_po_lines as Array<Record<string, unknown>>)
      : [];

    return {
      invoices,
      wrx: {
        currency: agingCcy,
        totalNet: parseDecimal(aging.total_net_balance as string | number),
        gl2110Balance: parseDecimal(aging.gl_2110_balance as string | number),
        reconciliationDelta: parseDecimal(aging.reconciliation_delta as string | number),
        reconcilesToGl: Boolean(aging.reconciles_to_gl ?? true),
        stale90PlusCount: Number(aging.stale_90_plus_count ?? 0),
        openPoLineCount: openPoLines.length,
        buckets: [
          { label: "0–30 Days", amount: parseDecimal(aging.bucket_0_30 as string | number), action: "Current GR/IR" },
          { label: "31–60 Days", amount: parseDecimal(aging.bucket_31_60 as string | number), action: "Follow up vendor IR" },
          { label: "61–90 Days", amount: parseDecimal(aging.bucket_61_90 as string | number), action: "Escalated AP review" },
          { label: "90+ Days (MR11)", amount: parseDecimal(aging.bucket_90_plus as string | number), action: "MR11 write-off review" },
        ],
      },
    };
  }, [effectiveHanaCompany, hanaFunctionalCurrency, hanaGrIrQuery.data, isLiveServerConnected]);

  // 5. Live HANA Controlling P&L, Dual-Book Assets & CKM3N (ZERO BKQ fallback when live!)
  const controllingRowsAll = useMemo(() => {
    if (!isLiveServerConnected) {
      return BKQ_CONTROLLING_PNL;
    }
    const live = hanaControllingQuery.data as Record<string, unknown> | undefined;
    if (!live) return [];
    const rep = (live.controlling_report ?? {}) as Record<string, unknown>;
    const ccy = safeCurrency(rep.functional_currency, hanaFunctionalCurrency);
    if (Array.isArray(live.controlling_pnl) && live.controlling_pnl.length > 0) {
      return (live.controlling_pnl as Array<Record<string, unknown>>).map((r, idx) => {
        const fmtVal = (v: unknown) => {
          const s = String(v ?? "0");
          return /^[-+]?\d/.test(s.trim()) ? formatMoney(s, ccy) : s;
        };
        return {
          id: String(r.id ?? `live-co-${idx}`),
          rcntr: String(r.rcntr ?? r.cost_center ?? ""),
          prctr: String(r.prctr ?? r.profit_center ?? ""),
          wbs: String(r.wbs ?? r.ps_posid ?? ""),
          zzProductLine: String(r.zz_product_line ?? ""),
          revenue: fmtVal(r.revenue),
          cogs: fmtVal(r.cogs),
          margin: fmtVal(r.margin),
          marginPct: String(r.margin_pct ?? "—"),
        };
      });
    }
    return [];
  }, [hanaControllingQuery.data, hanaFunctionalCurrency, isLiveServerConnected]);

  const coSliceChips = useMemo<string[]>(() => {
    if (!isLiveServerConnected) {
      return ["all", "CC-2010-ASM", "PC-DRIVES", "P-2026-CHEV-01", "ACTUATORS"];
    }
    const chips: string[] = ["all"];
    for (const r of controllingRowsAll) {
      for (const candidate of [r.rcntr, r.prctr, r.wbs, r.zzProductLine]) {
        if (candidate && !chips.includes(candidate) && chips.length < 8) {
          chips.push(candidate);
        }
      }
    }
    return chips;
  }, [controllingRowsAll, isLiveServerConnected]);

  const filteredCoPnl = useMemo(() => {
    if (coSliceFilter === "all") return controllingRowsAll;
    return controllingRowsAll.filter(
      (r) =>
        r.rcntr === coSliceFilter ||
        r.prctr === coSliceFilter ||
        r.wbs === coSliceFilter ||
        r.zzProductLine === coSliceFilter,
    );
  }, [coSliceFilter, controllingRowsAll]);

  const liveDualBookAssets = useMemo(() => {
    if (!isLiveServerConnected) return null;
    const live = hanaControllingQuery.data as Record<string, unknown> | undefined;
    const report = live?.dual_book_assets as Record<string, unknown> | undefined;
    if (!report) return null;
    const ccy = safeCurrency(report.currency, hanaFunctionalCurrency);
    const assets = Array.isArray(report.assets)
      ? (report.assets as Array<Record<string, unknown>>).map((a) => {
          const ac = safeCurrency(a.currency, ccy);
          return {
            anln1: String(a.anln1 ?? ""),
            description: String(a.description ?? "Fixed Asset"),
            bukrs: String(a.bukrs ?? effectiveHanaCompany),
            capDate: String(a.capitalization_date ?? ""),
            currency: ac,
            acquisitionCost: formatMoney(a.acquisition_cost as string | number, ac),
            bookArea: String(a.book_area ?? "01"),
            bookLedger: String(a.book_ledger ?? "0L"),
            bookNbv: formatMoney(a.book_nbv as string | number, ac),
            bookAccumDepr: formatMoney(a.book_accum_depr as string | number, ac),
            taxArea: String(a.tax_area ?? "30"),
            taxLedger: String(a.tax_ledger ?? "2L"),
            taxNbv: formatMoney(a.tax_nbv as string | number, ac),
            taxAccumDepr: formatMoney(a.tax_accum_depr as string | number, ac),
            basisDelta: formatMoney(a.nbv_basis_delta as string | number, ac),
            dtl: a.deferred_tax_impact !== undefined && a.deferred_tax_impact !== null
              ? formatMoney(a.deferred_tax_impact as string | number, ac)
              : null,
          };
        })
      : [];
    return {
      currency: ccy,
      fiscalYear: Number(report.fiscal_year ?? new Date().getFullYear()),
      assets,
      totalBasisDelta: formatMoney(report.total_basis_delta as string | number, ccy),
    };
  }, [effectiveHanaCompany, hanaControllingQuery.data, hanaFunctionalCurrency, isLiveServerConnected]);

  const liveMaterialLedger = useMemo(() => {
    if (!isLiveServerConnected) return null;
    const live = hanaControllingQuery.data as Record<string, unknown> | undefined;
    const report = live?.material_ledger as Record<string, unknown> | undefined;
    if (!report) return null;
    const ccy = safeCurrency(report.currency, hanaFunctionalCurrency);
    const materials = Array.isArray(report.materials)
      ? (report.materials as Array<Record<string, unknown>>).map((m) => {
          const mc = safeCurrency(m.currency, ccy);
          return {
            matnr: String(m.matnr ?? ""),
            bwkey: String(m.bwkey ?? report.plant ?? ""),
            period: `${String(m.fiscal_year ?? report.fiscal_year ?? "")}-${String(m.period ?? report.period ?? "").padStart(2, "0")}`,
            curtp: String(m.curtp ?? "10"),
            vprsv: String(m.vprsv ?? "S"),
            currency: mc,
            stprs: formatMoney(m.standard_unit_price as string | number, mc),
            prd: formatMoney(m.single_level_variance_per_unit as string | number, mc, true),
            pry: formatMoney(m.multi_level_variance_per_unit as string | number, mc, true),
            pup: formatMoney(m.periodic_unit_price as string | number, mc),
            totalDiff: formatMoney(m.total_variance_per_unit as string | number, mc, true),
            endingActual: formatMoney(m.ending_inventory_actual_value as string | number, mc),
          };
        })
      : [];
    return {
      plant: String(report.plant ?? ""),
      currency: ccy,
      tiesToInventory: Boolean(report.ties_to_ending_inventory ?? true),
      materials,
    };
  }, [hanaControllingQuery.data, hanaFunctionalCurrency, isLiveServerConnected]);

  // Core Books Statements (NEVER silently fall back to demo on live server!)
  const model = useMemo<StatementsModel | null>(() => {
    if (!isLiveServerConnected) {
      return buildDemoStatements(basis);
    }
    return extractLiveStatements(statementsQuery.data, isAgFarm);
  }, [isLiveServerConnected, statementsQuery.data, basis, isAgFarm]);

  const scheduleFModel = useMemo<ScheduleFModel | null>(() => {
    if (!isLiveServerConnected) {
      return buildPreviewScheduleF(basis, fromDate, toDate);
    }
    return (
      extractScheduleF(scheduleFQuery.data) ??
      extractScheduleF(statementsQuery.data)
    );
  }, [isLiveServerConnected, scheduleFQuery.data, statementsQuery.data, basis, fromDate, toDate]);

  const bridgeModels = useMemo<{
    accrual: StatementsModel | null;
    cash: StatementsModel | null;
  }>(() => {
    if (!isLiveServerConnected) {
      return {
        accrual: buildDemoStatements("accrual"),
        cash: buildDemoStatements("cash"),
      };
    }
    return {
      accrual: extractLiveStatements(bridgeAccrualQuery.data, isAgFarm),
      cash: extractLiveStatements(bridgeCashQuery.data, isAgFarm),
    };
  }, [bridgeAccrualQuery.data, bridgeCashQuery.data, isLiveServerConnected, isAgFarm]);

  const bridgeAccountRows = useMemo(() => {
    const a = bridgeModels.accrual;
    const c = bridgeModels.cash;
    if (!a || !c) return [];

    const buildSection = (
      section: string,
      accLines: StatementLine[],
      cashLines: StatementLine[],
    ) => {
      const map = new Map<string, { code: string; name: string; section: string; accrual: number; cash: number }>();
      for (const l of accLines) {
        map.set(l.code, { code: l.code, name: l.name, section, accrual: l.amount, cash: 0 });
      }
      for (const l of cashLines) {
        const existing = map.get(l.code);
        if (existing) existing.cash = l.amount;
        else map.set(l.code, { code: l.code, name: l.name, section, accrual: 0, cash: l.amount });
      }
      return Array.from(map.values()).sort((x, y) => x.code.localeCompare(y.code));
    };

    return [
      ...buildSection("Revenue", a.revenue, c.revenue),
      ...buildSection("COGS", a.cogs, c.cogs),
      ...buildSection("Operating Expense", a.opex, c.opex),
    ];
  }, [bridgeModels.accrual, bridgeModels.cash]);

  const dimensionRows = useMemo<DimensionPnlRow[] | null>(() => {
    const base: DimensionPnlRow[] | null = !isLiveServerConnected
      ? DEMO_DIMENSION_PNL.map((row) => ({
          dimension: row.dimension,
          revenue: parseDecimal(row.revenue),
          cogs: parseDecimal(row.cogs),
          grossMargin: parseDecimal(row.grossMargin),
          opex: parseDecimal(row.opex),
          netIncome: parseDecimal(row.netIncome),
        }))
      : extractLiveDimensionPnl(dimensionPnlQuery.data);
    if (!base) return null;
    if (dimensionKey !== "enterprise") return base;
    return base.map((row) => {
      const savedAcres = enterpriseAcresMap.get(row.dimension.trim().toLowerCase()) ?? null;
      const acres = row.acres != null && row.acres > 0 ? row.acres : savedAcres;
      const revPerAcre =
        row.revenuePerAcre != null
          ? row.revenuePerAcre
          : acres && acres > 0
            ? row.revenue / acres
            : null;
      const netPerAcre =
        row.netPerAcre != null
          ? row.netPerAcre
          : acres && acres > 0
            ? row.netIncome / acres
            : null;
      return {
        ...row,
        acres,
        revenuePerAcre: revPerAcre,
        netPerAcre,
      };
    });
  }, [dimensionPnlQuery.data, isLiveServerConnected, dimensionKey, enterpriseAcresMap]);

  const trialBalanceModel = useMemo(() => {
    if (isLiveServerConnected) {
      return extractLiveTrialBalance(trialBalanceQuery.data);
    }
    if (!model) return null;
    const all: TrialBalanceRow[] = [
      ...model.currentAssets.map((a) => ({ ...a, type: "Asset", dr: a.amount > 0 ? a.amount : 0, cr: a.amount < 0 ? -a.amount : 0 })),
      ...model.fixedAssets.map((a) => ({ ...a, type: "Fixed Asset", dr: a.amount > 0 ? a.amount : 0, cr: a.amount < 0 ? -a.amount : 0 })),
      ...model.currentLiabilities.map((l) => ({ ...l, type: "Liability", dr: 0, cr: l.amount })),
      ...model.longTermLiabilities.map((l) => ({ ...l, type: "Long-Term Liability", dr: 0, cr: l.amount })),
      ...model.equityAccounts.map((e) => ({ ...e, type: "Equity", dr: e.amount < 0 ? -e.amount : 0, cr: e.amount > 0 ? e.amount : 0 })),
      ...model.revenue.map((r) => ({ ...r, type: "Revenue", dr: 0, cr: r.amount })),
      ...model.cogs.map((c) => ({ ...c, type: "COGS", dr: c.amount, cr: 0 })),
      ...model.variances.map((v) => ({ ...v, type: "Variance", dr: v.amount > 0 ? v.amount : 0, cr: v.amount < 0 ? -v.amount : 0 })),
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
  }, [isLiveServerConnected, trialBalanceQuery.data, model]);

  const renderLiveStateCardBody = (
    label: string,
    query: { isLoading: boolean; error: unknown; refetch: () => Promise<unknown> },
  ) => {
    if (!authUser) {
      return (
        <div className="card-body">
          <div
            className="banner banner-warn"
            data-testid="reports-auth-banner"
            style={{ justifyContent: "space-between", alignItems: "center" }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
              <LogIn size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
              <div>
                <strong>Sign in required to load live {label}</strong> for{" "}
                <span className="mono">{activeTenant}</span>.
              </div>
            </div>
            <button type="button" className="btn btn-primary" onClick={() => setAuthModalOpen(true)}>
              Sign In
            </button>
          </div>
        </div>
      );
    }
    if (query.error) {
      const formatted = formatApiError(query.error);
      const isAuthErr = query.error instanceof BomcadApiError && query.error.status === 401;
      return (
        <div className="card-body">
          <div
            className="banner banner-error"
            data-testid="reports-error-banner"
            style={{ justifyContent: "space-between", alignItems: "center" }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
              <AlertTriangle size={16} style={{ color: "var(--status-red)", flexShrink: 0 }} />
              <div>
                <strong>
                  Failed to load live {label} ({formatted.title})
                </strong>{" "}
                — {formatted.message}
              </div>
            </div>
            <div style={{ display: "flex", gap: 6 }}>
              {isAuthErr && (
                <button type="button" className="btn btn-primary" onClick={() => setAuthModalOpen(true)}>
                  Sign In
                </button>
              )}
              <button type="button" className="btn" onClick={() => void query.refetch()}>
                <RefreshCw size={13} />
                <span>Retry</span>
              </button>
            </div>
          </div>
        </div>
      );
    }
    if (query.isLoading) {
      return (
        <div className="card-body" data-testid="reports-loading-state" style={{ color: "var(--text-secondary)" }}>
          Loading live {label} for <span className="mono">{activeTenant}</span> ({fromDate} → {toDate})…
        </div>
      );
    }
    return (
      <div className="card-body" style={{ color: "var(--text-muted)" }}>
        No live {label} data returned for <span className="mono">{activeTenant}</span> in {fromDate} → {toDate}.
      </div>
    );
  };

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

  // =========================================================================
  // Handlers: CPA Export/Import & Bookkeeper/Controller Close Drawers
  // =========================================================================

  const invalidateFinanceQueries = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["schedule-f", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["trial-balance", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["dimension-pnl", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ag-enterprise-acres", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["books-closed-periods", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["books-accounts", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["shell-overview", activeTenant] }),
    ]);
  };

  const handleSaveEnterpriseAcres = async (enterprise: string) => {
    const acresNum = parseDecimal(editingAcresVal);
    if (acresNum <= 0) {
      pushToast({ tone: "warn", title: "Enter a positive acreage value" });
      return;
    }
    if (!isLiveServerConnected) {
      setEditingAcresKey(null);
      pushToast({ tone: "ok", title: `Updated ${enterprise} to ${acresNum} acres (preview)` });
      return;
    }
    setSavingAcresKey(enterprise);
    try {
      await bomcadApi.setEnterpriseAcres(
        activeTenant,
        enterprise,
        acresNum.toString(),
        activeTenantObj?.companies?.[0],
      );
      setEditingAcresKey(null);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["ag-enterprise-acres", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["dimension-pnl", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Saved ${acresNum} acres for ${enterprise}`,
        detail: "Updated $/Acre metrics across Enterprise P&L.",
      });
    } catch (err) {
      reportApiError(`Save acreage for ${enterprise}`, err);
    } finally {
      setSavingAcresKey(null);
    }
  };

  const handleLockPriorTaxYear = async () => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "ok",
        title: `Locked tax year ${priorTaxYear} (preview)`,
      });
      return;
    }
    setLockingTaxYear(true);
    try {
      const res = await bomcadApi.lockTaxYear(
        activeTenant,
        priorTaxYear,
        activeTenantObj?.companies?.[0],
      );
      await invalidateFinanceQueries();
      pushToast({
        tone: "ok",
        title: `Locked Tax Year ${res.year}`,
        detail: `Closed ${res.locked_periods.length} month(s) (${res.already_closed_periods.length} already closed).`,
      });
    } catch (err) {
      reportApiError(`Lock tax year ${priorTaxYear}`, err);
    } finally {
      setLockingTaxYear(false);
    }
  };

  const handleConfirmRestoreBackup = async () => {
    if (!pendingRestoreFile) return;
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Backup restore requires a live workspace`,
        detail: `Selected ${pendingRestoreFile.name}. Sign in to restore your local backup archive.`,
      });
      setPendingRestoreFile(null);
      return;
    }
    setRestoringBackup(true);
    try {
      const res = await bomcadApi.restoreTenantBackup(activeTenant, pendingRestoreFile);
      setPendingRestoreFile(null);
      await queryClient.invalidateQueries();
      pushToast({
        tone: "ok",
        title: `Restored Backup Successfully`,
        detail: `${res.event_count} ledger events & ${res.restored_attachments} attachment(s) restored. Pre-restore safety backup saved (${res.pre_restore_snapshot.filename}).`,
      });
    } catch (err) {
      reportApiError("Restore local backup", err);
    } finally {
      setRestoringBackup(false);
    }
  };

  // CSV & Print helpers for all financial statements
  const handleExportScheduleFCsv = () => {
    if (!scheduleFModel) return;
    const rows: Array<Array<string | number>> = [
      ...scheduleFModel.partIIncome.map((l) => [
        "Part I — Farm Income",
        `Line ${l.line}`,
        l.label,
        normalizeZero(l.amount).toFixed(2),
      ]),
      [
        "Subtotal",
        "Line 9",
        "Gross Farm Income",
        normalizeZero(scheduleFModel.grossFarmIncomeLine9).toFixed(2),
      ],
      ...scheduleFModel.partIIExpenses.map((l) => [
        "Part II — Farm Expenses",
        `Line ${l.line}`,
        l.label,
        normalizeZero(l.amount).toFixed(2),
      ]),
      [
        "Subtotal",
        "Line 33",
        "Total Farm Expenses",
        normalizeZero(scheduleFModel.totalFarmExpensesLine33).toFixed(2),
      ],
      [
        "Total",
        "Line 34",
        "Net Farm Profit or (Loss)",
        normalizeZero(scheduleFModel.netFarmProfitLine34).toFixed(2),
      ],
      ...scheduleFModel.form4797Dispositions.map((d) => [
        d.formPart,
        d.accountCode,
        `${d.accountName} (${d.taxLineHint})`,
        normalizeZero(d.netAmount).toFixed(2),
      ]),
      [
        "Subtotal",
        "Form 4797",
        "Form 4797 Net Dispositions (Not Subject to SE Tax)",
        normalizeZero(scheduleFModel.form4797NetTotal).toFixed(2),
      ],
      [
        "Total",
        "Combined",
        "Total Comprehensive Net Income",
        normalizeZero(scheduleFModel.totalComprehensiveNetIncome).toFixed(2),
      ],
    ];
    exportRowsToCsv(
      `schedule-f-${scheduleFTaxYear ?? (fromDate && toDate ? `${fromDate}_to_${toDate}` : "all")}-${basis}.csv`,
      ["Section", "IRS Line / Code", "Description", "Amount"],
      rows,
    );
    pushToast({ tone: "ok", title: "Exported IRS Schedule F CSV" });
  };

  const handlePrintScheduleF = () => {
    if (!scheduleFModel) return;
    const rows: string[][] = [
      ...scheduleFModel.partIIncome.map((l) => [`Line ${l.line}`, l.label, formatMoney(l.amount)]),
      ["Line 9", "Gross Farm Income", formatMoney(scheduleFModel.grossFarmIncomeLine9)],
      ...scheduleFModel.partIIExpenses.map((l) => [`Line ${l.line}`, l.label, formatMoney(l.amount)]),
      ["Line 33", "Total Farm Expenses", formatMoney(scheduleFModel.totalFarmExpensesLine33)],
      ["Line 34", "Net Farm Profit or (Loss)", formatMoney(scheduleFModel.netFarmProfitLine34)],
      ...scheduleFModel.form4797Dispositions.map((d) => [
        d.accountCode,
        `${d.accountName} — ${d.formPart}`,
        formatMoney(d.netAmount),
      ]),
      ["Form 4797", "Net Dispositions (Not Subject to SE Tax)", formatMoney(scheduleFModel.form4797NetTotal)],
      ["Total", "Total Comprehensive Net Income", formatMoney(scheduleFModel.totalComprehensiveNetIncome)],
    ];
    printLedgerTable({
      title: `IRS Schedule F (Form 1040) — ${basis === "cash" ? "Cash Basis" : "Accrual Basis"}`,
      subtitle: `${activeTenant} · ${scheduleFModel.from || fromDate} to ${scheduleFModel.to || toDate}`,
      headers: ["Line / Code", "Description", "Amount"],
      rows,
      rightAlignCols: [2],
    });
  };

  const handleExportPnlCsv = () => {
    if (!model) return;
    const rows: Array<Array<string | number>> = [
      ...model.revenue.map((l) => ["Revenue", l.code, l.name, normalizeZero(l.amount).toFixed(2)]),
      ["Subtotal", "", "Total Revenue", normalizeZero(model.totalRevenue).toFixed(2)],
      ...model.cogs.map((l) => ["COGS", l.code, l.name, normalizeZero(l.amount).toFixed(2)]),
      ["Subtotal", "", "Total COGS", normalizeZero(model.totalCogs).toFixed(2)],
      ["Subtotal", "", "Gross Profit / Margin", normalizeZero(model.grossMargin).toFixed(2)],
      ...model.variances.map((l) => ["Variances", l.code, l.name, normalizeZero(l.amount).toFixed(2)]),
      ...(model.variances.length > 0 || Math.abs(model.totalVariances) > 0.001
        ? [["Subtotal", "", "Total Variances", normalizeZero(model.totalVariances).toFixed(2)]]
        : []),
      ...model.opex.map((l) => ["Operating Expenses", l.code, l.name, normalizeZero(l.amount).toFixed(2)]),
      ["Subtotal", "", "Total Operating Expenses", normalizeZero(model.totalOpex).toFixed(2)],
      ...model.fx.map((l) => ["FX Gain / Loss", l.code, l.name, normalizeZero(l.amount).toFixed(2)]),
      ...(model.fx.length > 0 || Math.abs(model.totalFxGainLoss) > 0.001
        ? [["Subtotal", "", "Total FX Gain / (Loss)", normalizeZero(model.totalFxGainLoss).toFixed(2)]]
        : []),
      [
        "Total",
        "",
        `Net Income (${basis === "cash" ? "Cash Basis" : "Accrual Basis"})`,
        normalizeZero(model.netIncome).toFixed(2),
      ],
    ];
    exportRowsToCsv(
      `profit-and-loss-${basis}-${fromDate}-to-${toDate}.csv`,
      ["Section", "GL Code", "Account Name", `Amount (${basis === "cash" ? "Cash" : "Accrual"})`],
      rows,
    );
    pushToast({ tone: "ok", title: "Exported Profit & Loss CSV" });
  };

  const handlePrintPnl = () => {
    if (!model) return;
    const rows: string[][] = [
      ...model.revenue.map((l) => [l.code, l.name, formatMoney(l.amount)]),
      ["", "Total Revenue", formatMoney(model.totalRevenue)],
      ...model.cogs.map((l) => [l.code, l.name, formatMoney(l.amount)]),
      ["", "Total COGS", formatMoney(model.totalCogs)],
      ["", "Gross Profit / Margin", formatMoney(model.grossMargin)],
      ...(model.variances.length > 0 || Math.abs(model.totalVariances) > 0.001
        ? [
            ...model.variances.map((l) => [l.code, l.name, formatMoney(l.amount)]),
            ["", "Total Variances", formatMoney(model.totalVariances)],
          ]
        : []),
      ...model.opex.map((l) => [l.code, l.name, formatMoney(l.amount)]),
      ["", "Total Operating Expenses", formatMoney(model.totalOpex)],
      ...(model.fx.length > 0 || Math.abs(model.totalFxGainLoss) > 0.001
        ? [
            ...model.fx.map((l) => [l.code, l.name, formatMoney(l.amount)]),
            ["", "Total FX Gain / (Loss)", formatMoney(model.totalFxGainLoss)],
          ]
        : []),
      ["", `Net Income (${basis === "cash" ? "Cash Basis" : "Accrual Basis"})`, formatMoney(model.netIncome)],
    ];
    printLedgerTable({
      title: `Profit & Loss Statement — ${basis === "cash" ? "Cash Basis" : "Accrual Basis"}`,
      subtitle: `${activeTenant} · ${fromDate} to ${toDate}`,
      headers: ["GL Code", "Account Name", "Amount"],
      rows,
      rightAlignCols: [2],
    });
  };

  const handleExportBalanceSheetCsv = () => {
    if (!model) return;
    const bsBasisShort = model.balanceSheetBasis === "cash" ? "Cash" : "Accrual";
    const rows: Array<Array<string | number>> = [
      ...model.currentAssets.map((a) => ["Current Assets", a.code, a.name, a.amount.toFixed(2)]),
      ...model.fixedAssets.map((a) => ["Fixed Assets", a.code, a.name, a.amount.toFixed(2)]),
      ["Total", "", "Total Assets", model.totalAssets.toFixed(2)],
      ...model.currentLiabilities.map((l) => ["Current Liabilities", l.code, l.name, l.amount.toFixed(2)]),
      ...model.longTermLiabilities.map((l) => ["Long-Term Liabilities", l.code, l.name, l.amount.toFixed(2)]),
      ["Total", "", "Total Liabilities", model.totalLiabilities.toFixed(2)],
      ...model.otherEquityAccounts.map((e) => ["Equity", e.code, e.name, e.amount.toFixed(2)]),
      ...model.retainedEarningsAccounts.map((e) => ["Equity", e.code, e.name, e.amount.toFixed(2)]),
      ["Equity", "NET", "Current Period Net Income", model.currentPeriodNetIncome.toFixed(2)],
      ["Total", "", "Total Equity", model.totalEquity.toFixed(2)],
      ["Total", "", "Total Liabilities & Equity", (model.totalLiabilities + model.totalEquity).toFixed(2)],
    ];
    exportRowsToCsv(
      `balance-sheet-${model.balanceSheetBasis}-${toDate}.csv`,
      ["Section", "GL Code", "Account", `Balance (${bsBasisShort})`],
      rows,
    );
    pushToast({ tone: "ok", title: "Exported Balance Sheet CSV" });
  };

  const handlePrintBalanceSheet = () => {
    if (!model) return;
    const bsBasisLabel = model.balanceSheetBasis === "cash" ? "Cash Basis" : "Accrual Basis";
    const rows: string[][] = [
      ...model.currentAssets.map((a) => [a.code, a.name, formatMoney(a.amount)]),
      ...model.fixedAssets.map((a) => [a.code, a.name, formatMoney(a.amount)]),
      ["", "Total Assets", formatMoney(model.totalAssets)],
      ...model.currentLiabilities.map((l) => [l.code, l.name, formatMoney(l.amount)]),
      ...model.longTermLiabilities.map((l) => [l.code, l.name, formatMoney(l.amount)]),
      ["", "Total Liabilities", formatMoney(model.totalLiabilities)],
      ...model.otherEquityAccounts.map((e) => [e.code, e.name, formatMoney(e.amount)]),
      ...model.retainedEarningsAccounts.map((e) => [e.code, e.name, formatMoney(e.amount)]),
      ["NET", "Current Period Net Income", formatMoney(model.currentPeriodNetIncome)],
      ["", "Total Equity", formatMoney(model.totalEquity)],
      ["", "Total Liabilities & Equity", formatMoney(model.totalLiabilities + model.totalEquity)],
    ];
    printLedgerTable({
      title: `Balance Sheet (${bsBasisLabel}) — As Of ${toDate}`,
      subtitle: `${activeTenant} · ${bsBasisLabel} · ${model.isBalanced ? "Balanced" : "Imbalance Detected"}`,
      headers: ["GL Code", "Account", "Balance"],
      rows,
      rightAlignCols: [2],
    });
  };

  const handleExportDimensionCsv = () => {
    if (!dimensionRows) return;
    const rows = dimensionRows.map((r) => [
      r.dimension,
      r.acres != null ? r.acres.toString() : "",
      r.netPerAcre != null ? r.netPerAcre.toFixed(2) : "",
      r.physicalQty != null ? `${r.physicalQty}${r.physicalUnit ? ` ${r.physicalUnit}` : ""}` : "",
      r.avgPricePerUnit != null ? r.avgPricePerUnit.toFixed(2) : "",
      r.revenue.toFixed(2),
      r.cogs.toFixed(2),
      r.grossMargin.toFixed(2),
      r.opex.toFixed(2),
      r.netIncome.toFixed(2),
    ]);
    exportRowsToCsv(
      `enterprise-pnl-${dimensionKey}-${basis}-${fromDate}-to-${toDate}.csv`,
      ["Enterprise", "Acres", "Net $/Acre", "Volume", "Avg $/Unit", "Revenue", "COGS", "Gross Margin", "OpEx", "Net Income"],
      rows,
    );
    pushToast({ tone: "ok", title: "Exported Enterprise P&L CSV" });
  };

  const handlePrintDimension = () => {
    if (!dimensionRows) return;
    const rows = dimensionRows.map((r) => [
      r.dimension,
      r.acres != null ? `${r.acres} ac` : "—",
      r.netPerAcre != null ? `${formatMoney(r.netPerAcre)}/ac` : "—",
      formatMoney(r.revenue),
      formatMoney(r.cogs),
      formatMoney(r.opex),
      formatMoney(r.netIncome),
    ]);
    printLedgerTable({
      title: `${DIMENSION_HUMAN_LABELS[dimensionKey] ?? "By Enterprise"} P&L — ${basis === "cash" ? "Cash Basis" : "Accrual Basis"}`,
      subtitle: `${activeTenant} · ${fromDate} to ${toDate}`,
      headers: ["Enterprise", "Acres", "Net $/Acre", "Revenue", "COGS", "OpEx", "Net Income"],
      rows,
      rightAlignCols: [1, 2, 3, 4, 5, 6],
    });
  };

  const handleExportCashFlowCsv = () => {
    if (!model) return;
    const cf = model.cashFlow;
    const rows: Array<Array<string | number>> = [
      ["Net Income", cf.netIncome.toFixed(2)],
      ["Operating Working-Capital & Non-Cash Adjustments", cf.operatingAdjustments.toFixed(2)],
      ["Net Cash Provided by Operating Activities", cf.operatingCashFlow.toFixed(2)],
      ["Investing Activities (Equipment & Fixed Assets)", cf.investingCashFlow.toFixed(2)],
      ["Financing Activities (Loans, LOC & Owner Draws)", cf.financingCashFlow.toFixed(2)],
      [`Net Change in Cash (${fromDate} to ${toDate})`, cf.netChangeInCash.toFixed(2)],
      ["Beginning Bank Cash", cf.beginningBankCash.toFixed(2)],
      ...cf.bankBalances.map((b) => [`GL ${b.code} Bank Balance`, b.balance.toFixed(2)]),
      ["Ending Bank Cash", cf.endingBankCash.toFixed(2)],
    ];
    exportRowsToCsv(`cash-flow-${fromDate}-to-${toDate}.csv`, ["Line Item", "Amount"], rows);
    pushToast({ tone: "ok", title: "Exported Cash Flow CSV" });
  };

  const handlePrintCashFlow = () => {
    if (!model) return;
    const cf = model.cashFlow;
    const rows: string[][] = [
      ["Net Income", formatMoney(cf.netIncome)],
      ["Operating Adjustments", formatMoney(cf.operatingAdjustments)],
      ["Net Cash from Operating Activities", formatMoney(cf.operatingCashFlow)],
      ["Investing Activities", formatMoney(cf.investingCashFlow)],
      ["Financing Activities", formatMoney(cf.financingCashFlow)],
      ["Net Change in Cash", formatMoney(cf.netChangeInCash)],
      ["Beginning Bank Cash", formatMoney(cf.beginningBankCash)],
      ["Ending Bank Cash", formatMoney(cf.endingBankCash)],
    ];
    printLedgerTable({
      title: "Statement of Cash Flows",
      subtitle: `${activeTenant} · ${fromDate} to ${toDate}`,
      headers: ["Cash Flow Activity", "Amount"],
      rows,
      rightAlignCols: [1],
    });
  };

  const handleExportTrialBalanceCsv = () => {
    if (!trialBalanceModel) return;
    const rows: Array<Array<string | number>> = [
      ...trialBalanceModel.rows.map((r) => [
        r.code,
        r.name,
        r.type,
        r.dr > 0 ? r.dr.toFixed(2) : "0.00",
        r.cr > 0 ? r.cr.toFixed(2) : "0.00",
      ]),
      ["", "Trial Balance Totals", "", trialBalanceModel.totalDebits.toFixed(2), trialBalanceModel.totalCredits.toFixed(2)],
    ];
    exportRowsToCsv(
      `trial-balance-${toDate}.csv`,
      ["GL Code", "Account", "Type", "Debit", "Credit"],
      rows,
    );
    pushToast({ tone: "ok", title: "Exported Trial Balance CSV" });
  };

  const handlePrintTrialBalance = () => {
    if (!trialBalanceModel) return;
    const rows: string[][] = [
      ...trialBalanceModel.rows.map((r) => [
        r.code,
        r.name,
        r.type,
        r.dr > 0 ? formatMoney(r.dr) : "—",
        r.cr > 0 ? formatMoney(r.cr) : "—",
      ]),
      ["", "Trial Balance Totals", "", formatMoney(trialBalanceModel.totalDebits), formatMoney(trialBalanceModel.totalCredits)],
    ];
    printLedgerTable({
      title: `Trial Balance — As Of ${toDate}`,
      subtitle: `${activeTenant} · ${trialBalanceModel.isBalanced ? "Debits == Credits" : "Imbalance"}`,
      headers: ["GL", "Account", "Type", "Debit", "Credit"],
      rows,
      rightAlignCols: [3, 4],
    });
  };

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

  const handleDownloadCpaZip = async () => {
    setDownloadingZip(true);
    const cpaProfileParam = profileConfig.cpaZipProfileParam;
    try {
      const res = await bomcadApi.downloadCpaZip(activeTenant, {
        from: fromDate,
        to: toDate,
        profile: cpaProfileParam,
        ...(extendedZip ? { extended: true } : {}),
      });
      triggerBlobDownload(res.blob, res.filename);
      pushToast({
        tone: "ok",
        title: `Downloaded CPA Accountant Package (${res.filename})`,
        detail: `${profileConfig.copy.taxScheduleLabel}${extendedZip ? " · Extended schedules included" : ""}${res.sha256 ? ` · SHA-256: ${res.sha256.slice(0, 16)}…` : ""}`,
      });
    } catch (err) {
      if (isLiveServerConnected) {
        reportApiError("CPA .zip export", err);
      } else {
        pushToast({
          tone: "info",
          title: "CPA .zip export requires live server",
          detail: `Local Studio Preview mode — resolved profile: ${cpaProfileParam} (${profileConfig.copy.taxScheduleLabel}).`,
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
      const res = await bomcadApi.booksOp<{ posted_count: number; entry_ids: string[] }>(
        activeTenant,
        "books.export.import_cpa_adjustments",
        {
          csv_text: csvText,
          period_13: cpaImportPeriod13,
          ...(activeCompany ? { company: activeCompany } : {}),
        },
      );
      await invalidateFinanceQueries();
      pushToast({
        tone: "ok",
        title: `Posted ${res.posted_count} CPA adjusting journal entries${cpaImportPeriod13 ? " (Period 13)" : ""}`,
        detail: res.entry_ids.join(", "),
      });
    } catch (err) {
      if (isLiveServerConnected) {
        reportApiError("CPA CSV import", err);
      } else {
        const lineCount = Math.max(1, csvText.trim().split(/\r?\n/).length - 1);
        pushToast({
          tone: "info",
          title: `Parsed ${lineCount} CPA adjusting lines from ${file.name}${cpaImportPeriod13 ? " (Period 13)" : ""} (Preview)`,
          detail: "Ready to post adjusting journal entries once connected to a live workspace.",
        });
      }
    }
  };

  // Manual JE balanced calculations & submit
  const jeTotals = useMemo(() => {
    let dr = 0;
    let cr = 0;
    let validCount = 0;
    for (const l of jeLines) {
      const d = parseDecimal(l.debit);
      const c = parseDecimal(l.credit);
      dr += d;
      cr += c;
      if (l.account.trim() && (d > 0 || c > 0)) validCount += 1;
    }
    const diff = Math.abs(dr - cr);
    return { dr, cr, diff, balanced: diff < 0.005 && dr > 0 && validCount >= 2 };
  }, [jeLines]);

  const handlePostManualJe = async () => {
    if (!jeTotals.balanced) return;
    setSubmittingJe(true);
    try {
      const lines = jeLines
        .filter((l) => l.account.trim() && (parseDecimal(l.debit) > 0 || parseDecimal(l.credit) > 0))
        .map((l) => {
          const dr = parseDecimal(l.debit);
          const cr = parseDecimal(l.credit);
          const rawDim = l.dimVal.trim();
          let dimensions: Record<string, unknown> | undefined;
          if (rawDim) {
            const eqIdx = rawDim.indexOf("=");
            if (eqIdx > 0 && rawDim.slice(eqIdx + 1).trim()) {
              const k = rawDim.slice(0, eqIdx).trim();
              const kLower = k.toLowerCase();
              const v = rawDim.slice(eqIdx + 1).trim();
              if (kLower === "enterprise") {
                dimensions = { enterprise: v };
              } else if (kLower === "field" || kLower === "field_tract") {
                dimensions = { field_tract: v };
              } else if (kLower === "class") {
                dimensions = { class: v };
              } else if (kLower === "job" || kLower === "job_id") {
                dimensions = { job_id: v };
              } else {
                dimensions = { custom: { [k]: v } };
              }
            } else {
              const fallbackKey = l.dimKey.trim().toLowerCase();
              if (!fallbackKey || fallbackKey === "enterprise") {
                dimensions = { enterprise: rawDim };
              } else {
                dimensions = { custom: { [l.dimKey.trim()]: rawDim } };
              }
            }
          }
          return {
            account: l.account.trim(),
            ...(dr > 0 ? { debit: dr.toFixed(2) } : {}),
            ...(cr > 0 ? { credit: cr.toFixed(2) } : {}),
            memo: l.memo.trim() || jeMemo.trim(),
            ...(l.costCenter.trim() ? { cost_center: l.costCenter.trim() } : {}),
            ...(dimensions ? { dimensions } : {}),
          };
        });

      const payload: Record<string, unknown> = {
        ...(activeCompany ? { company: activeCompany } : {}),
        date: jeDate,
        reference: jeReference.trim(),
        memo: jeMemo.trim(),
        period_13_adjustment: jePeriod13,
        ...(jePeriod13 ? { is_adjusting_entry: true } : {}),
        lines,
      };

      if (!isLiveServerConnected) {
        setManualJeOpen(false);
        pushToast({
          tone: "info",
          title: `Validated balanced JE (${formatMoney(jeTotals.dr)}) in Preview`,
          detail: "Connect a live workspace to post this journal entry.",
        });
        return;
      }

      const res = await bomcadApi.postManualJournal(activeTenant, payload);
      await invalidateFinanceQueries();
      const entryObj = (res.entry ?? res) as Record<string, unknown>;
      const entryId = String(entryObj.id ?? entryObj.entry_id ?? "JE");
      pushToast({
        tone: "ok",
        title: `Posted Manual Journal Entry ${entryId}`,
        detail: `${formatMoney(jeTotals.dr)} Dr == ${formatMoney(jeTotals.cr)} Cr${jePeriod13 ? " · Period 13" : ""}`,
      });
      setManualJeOpen(false);
      setJeReference("");
      setJeMemo("");
      setJePeriod13(false);
      setJeLines(makeEmptyJeLines(defaultJeDebitAccount));
    } catch (err) {
      reportApiError("Post Manual Journal Entry", err);
    } finally {
      setSubmittingJe(false);
    }
  };

  const handleReverseJe = async () => {
    if (!reverseEntryId.trim() || !reverseReason.trim()) return;
    setSubmittingReverse(true);
    try {
      if (!isLiveServerConnected) {
        setReverseJeOpen(false);
        pushToast({ tone: "info", title: `Validated reversal of ${reverseEntryId} (Preview)` });
        return;
      }
      const res = await bomcadApi.reverseJournal(activeTenant, reverseEntryId.trim(), {
        date: reverseDate,
        reason: reverseReason.trim(),
        ...(activeCompany ? { company: activeCompany } : {}),
      });
      await invalidateFinanceQueries();
      const revEntry = (res.entry ?? res) as Record<string, unknown>;
      pushToast({
        tone: "ok",
        title: `Reversed ${reverseEntryId.trim()} → ${String(revEntry.id ?? "Reversal Posted")}`,
        detail: reverseReason.trim(),
      });
      setReverseJeOpen(false);
      setReverseEntryId("");
      setReverseReason("");
    } catch (err) {
      reportApiError(`Reverse JE ${reverseEntryId}`, err);
    } finally {
      setSubmittingReverse(false);
    }
  };

  const handleSubmitPeriodAction = async () => {
    if (!/^\d{4}-\d{2}$/.test(periodYm.trim())) return;
    if (periodAction === "reopen" && !reopenReason.trim()) return;
    setSubmittingPeriod(true);
    try {
      if (!isLiveServerConnected) {
        setPeriodResult({
          period: periodYm,
          status: periodAction === "close" ? "closed" : "open",
          preview: true,
        });
        pushToast({
          tone: "info",
          title: `Period ${periodYm} ${periodAction} previewed`,
          detail: "Connect live server to commit fiscal period lock.",
        });
        return;
      }

      const res =
        periodAction === "close"
          ? await bomcadApi.closePeriod(activeTenant, periodYm.trim(), {
              ...(activeCompany ? { company: activeCompany } : {}),
              require_bank_reconciliation: requireBankRecon,
            })
          : await bomcadApi.reopenPeriod(activeTenant, periodYm.trim(), {
              ...(activeCompany ? { company: activeCompany } : {}),
              reason: reopenReason.trim(),
            });
      setPeriodResult(res);
      await invalidateFinanceQueries();
      pushToast({
        tone: "ok",
        title:
          periodAction === "close"
            ? `Closed fiscal period ${String(res.period ?? periodYm)}`
            : `Reopened fiscal period ${String(res.period ?? periodYm)}`,
        detail:
          periodAction === "close"
            ? `Ledger balanced=${String(res.ledger_balanced ?? true)}`
            : reopenReason.trim(),
      });
    } catch (err) {
      reportApiError(`${periodAction === "close" ? "Close" : "Reopen"} period ${periodYm}`, err);
    } finally {
      setSubmittingPeriod(false);
    }
  };

  const handleRunConsolidation = async () => {
    if (consolSlugs.length === 0) return;
    setSubmittingConsol(true);
    try {
      const fxRates =
        consolFxFrom.trim() && consolFxRate.trim()
          ? [
              {
                from: consolFxFrom.trim().toUpperCase(),
                to: consolCurrency.toUpperCase(),
                rate: consolFxRate.trim(),
                as_of: consolAsOf,
              },
            ]
          : [];
      const res = await bomcadApi.postConsolidation(activeTenant, {
        tenant_slugs: consolSlugs,
        as_of: consolAsOf,
        reporting_currency: consolCurrency,
        fx_rates: fxRates,
      });
      setConsolResult(res);
      pushToast({
        tone: "ok",
        title: `Group Consolidation computed across ${consolSlugs.length} entity vault(s)`,
        detail: `Reporting currency: ${consolCurrency} · As of ${consolAsOf}`,
      });
    } catch (err) {
      if (isLiveServerConnected) {
        reportApiError("Group Consolidation", err);
      } else {
        pushToast({
          tone: "info",
          title: "Group Consolidation requires live server",
          detail: "Attaches authorized SQLite tenant vaults read-only with IC 1250/2300 elimination.",
        });
      }
    } finally {
      setSubmittingConsol(false);
    }
  };

  const toggleConsolSlug = (slug: string) => {
    setConsolSlugs((prev) =>
      prev.includes(slug) ? prev.filter((s) => s !== slug) : [...prev, slug],
    );
  };

  return (
    <>
      <div className="page-header">
        <div className="page-header-left">
          <h1 className="page-title">Reports &amp; CPA</h1>
        </div>
        <div className="page-actions" style={{ flexWrap: "wrap", gap: 6 }}>
          <div
            className="segmented"
            role="group"
            aria-label="Tax year"
            data-testid="reports-tax-year-switcher"
          >
            {(
              [
                ["prior", String(priorTaxYear), `tax-year-${priorTaxYear}-btn`],
                ["current", String(currentCalendarYear), `tax-year-${currentCalendarYear}-btn`],
                ["ytd", "YTD", "tax-year-ytd-btn"],
                ["all", "All", "tax-year-all-btn"],
              ] as const
            ).map(([key, label, testId]) => (
              <button
                key={key}
                type="button"
                className={taxYearChoice === key ? "active" : ""}
                onClick={() => handleSelectTaxYear(key)}
                data-testid={testId}
              >
                {label}
              </button>
            ))}
          </div>
          <div className="segmented" role="group" aria-label="Accounting basis">
            <button
              type="button"
              className={basis === "cash" ? "active" : ""}
              onClick={() => setBasis("cash")}
              data-testid="basis-cash-btn"
            >
              Cash
            </button>
            <button
              type="button"
              className={basis === "accrual" ? "active" : ""}
              onClick={() => setBasis("accrual")}
              data-testid="basis-accrual-btn"
            >
              Accrual
            </button>
          </div>
          <button
            type="button"
            className="btn num"
            style={{
              height: 28,
              minHeight: 28,
              padding: "0 10px",
              fontSize: 12,
              color: showCustomDates ? "var(--ink-primary)" : "var(--ink-secondary)",
            }}
            onClick={() => setShowCustomDates((v) => !v)}
            aria-expanded={showCustomDates}
            title="Choose custom report date range"
          >
            {formatShortDate(fromDate)} – {formatShortDate(toDate, true)}
          </button>
          {reportTab !== "cpa-close" && caps.can_download_backup && (
            <button
              type="button"
              className="btn"
              onClick={() => void handleDownloadBackup()}
              disabled={downloadingBackup}
              data-testid="books-download-backup-btn"
              title="Download a complete local backup of your company workspace"
            >
              {downloadingBackup ? "Saving backup…" : "Back up"}
            </button>
          )}
          {reportTab !== "cpa-close" && caps.can_export_financials && (
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void handleDownloadCpaZip()}
              disabled={downloadingZip}
              data-testid="books-download-cpa-zip-btn"
              title={`Export CPA package for ${profileConfig.copy.taxScheduleLabel}`}
            >
              {downloadingZip ? "Preparing package…" : "Send to CPA"}
            </button>
          )}
        </div>
      </div>

      {showCustomDates && (
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "flex-end",
            gap: 10,
            marginBottom: 8,
            flexWrap: "wrap",
          }}
        >
          <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: 12, color: "var(--ink-muted)" }}>
            <span>From</span>
            <input
              type="date"
              className="input num"
              style={{ width: 132, height: 28, padding: "2px 6px", fontSize: 12 }}
              value={fromDate}
              onChange={(e) => setFromDate(e.target.value)}
              aria-label="Report start date"
            />
          </label>
          <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: 12, color: "var(--ink-muted)" }}>
            <span>To</span>
            <input
              type="date"
              className="input num"
              style={{ width: 132, height: 28, padding: "2px 6px", fontSize: 12 }}
              value={toDate}
              onChange={(e) => setToDate(e.target.value)}
              aria-label="Report end date"
            />
          </label>
        </div>
      )}

      <div
        className="subtabs"
        role="tablist"
        style={{ flexWrap: "nowrap", gap: 14, overflowX: "auto" }}
      >
        <button
          type="button"
          role="tab"
          aria-selected={reportTab === "pnl"}
          className={`subtab${reportTab === "pnl" ? " active" : ""}`}
          style={{ fontSize: 12.5 }}
          onClick={() => setReportTab("pnl")}
          data-testid="tab-pnl"
        >
          Profit &amp; Loss
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={reportTab === "schedule-f"}
          className={`subtab${reportTab === "schedule-f" ? " active" : ""}`}
          style={{ fontSize: 12.5 }}
          onClick={() => setReportTab("schedule-f")}
          data-testid="tab-schedule-f"
        >
          Schedule F
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={reportTab === "balance-sheet"}
          className={`subtab${reportTab === "balance-sheet" ? " active" : ""}`}
          style={{ fontSize: 12.5 }}
          onClick={() => setReportTab("balance-sheet")}
        >
          Balance Sheet
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={reportTab === "cash-flow"}
          className={`subtab${reportTab === "cash-flow" ? " active" : ""}`}
          style={{ fontSize: 12.5 }}
          onClick={() => setReportTab("cash-flow")}
        >
          Cash Flow
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={reportTab === "dimension"}
          className={`subtab${reportTab === "dimension" ? " active" : ""}`}
          style={{ fontSize: 12.5 }}
          onClick={() => setReportTab("dimension")}
        >
          By Enterprise
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={reportTab === "trial-balance"}
          className={`subtab${reportTab === "trial-balance" ? " active" : ""}`}
          style={{ fontSize: 12.5 }}
          onClick={() => setReportTab("trial-balance")}
        >
          Trial Balance
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={reportTab === "chart-of-accounts"}
          className={`subtab${reportTab === "chart-of-accounts" ? " active" : ""}`}
          style={{ fontSize: 12.5 }}
          onClick={() => setReportTab("chart-of-accounts")}
          data-testid="tab-chart-of-accounts"
        >
          Accounts
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={reportTab === "general-ledger"}
          className={`subtab${reportTab === "general-ledger" ? " active" : ""}`}
          style={{ fontSize: 12.5 }}
          onClick={() => setReportTab("general-ledger")}
          data-testid="tab-general-ledger"
        >
          General Ledger
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={reportTab === "cpa-close"}
          className={`subtab${reportTab === "cpa-close" ? " active" : ""}`}
          style={{ fontSize: 12.5 }}
          onClick={() => setReportTab("cpa-close")}
          data-testid="tab-cpa-close"
        >
          Year-end close
        </button>
        {showHanaTab && (
          <button
            type="button"
            role="tab"
            aria-selected={reportTab === "hana-finance"}
            className={`subtab${reportTab === "hana-finance" ? " active" : ""}`}
            style={{ fontSize: 12.5 }}
            onClick={() => setReportTab("hana-finance")}
            data-testid="hana-finance-tab"
          >
            SAP HANA
          </button>
        )}
      </div>

      {/* Chart of Accounts */}
      {reportTab === "chart-of-accounts" && (
        <ChartOfAccountsPanel
          isAgProfile={activeTenantObj?.business_profile === "ag_farm"}
          onViewRegister={(accountCode) => {
            setGlAccountFilter(accountCode);
            setReportTab("general-ledger");
          }}
        />
      )}

      {/* General Ledger */}
      {reportTab === "general-ledger" && (
        <GeneralLedgerPanel
          selectedAccount={glAccountFilter}
          onSelectAccount={setGlAccountFilter}
        />
      )}

      {/* CPA & Close Workbench (Controller Actions, CPA Package, Local Backup) */}
      {reportTab === "cpa-close" && (
        <div
          style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}
          data-testid="cpa-close-panel"
        >
          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <Lock size={14} />
                <span>Accountant &amp; Period Close Tools</span>
              </h2>
              <span className="badge badge-neutral mono">
                Tax Pack: {profileConfig.copy.taxScheduleLabel}
              </span>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <p style={{ margin: 0, fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                Post adjusting journal entries, reverse mistakes without erasing audit history, lock closed accounting periods, or run multi-company consolidation.
              </p>
              <div
                style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}
                data-testid="books-close-actions-bar"
              >
                {caps.can_post_journal && (
                  <>
                    <button
                      type="button"
                      className="btn"
                      onClick={() => setManualJeOpen(true)}
                      data-testid="open-manual-je-btn"
                    >
                      <FilePlus2 size={13} />
                      <span>Post Manual JE</span>
                    </button>
                    <button
                      type="button"
                      className="btn"
                      onClick={() => setReverseJeOpen(true)}
                      data-testid="open-reverse-je-btn"
                    >
                      <RotateCcw size={13} />
                      <span>Reverse JE</span>
                    </button>
                  </>
                )}
                {caps.can_close_period && (
                  <>
                    <button
                      type="button"
                      className="btn"
                      onClick={() => {
                        setPeriodResult(null);
                        setPeriodCloseOpen(true);
                      }}
                      data-testid="open-period-close-btn"
                    >
                      <Lock size={13} />
                      <span>Close / Reopen Period</span>
                    </button>
                    <button
                      type="button"
                      className="btn btn-primary"
                      disabled={lockingTaxYear}
                      onClick={() => void handleLockPriorTaxYear()}
                      data-testid="lock-prior-tax-year-btn"
                    >
                      <ShieldCheck size={13} />
                      <span>
                        {lockingTaxYear
                          ? `Locking ${priorTaxYear}…`
                          : `Lock Prior Tax Year (${priorTaxYear})`}
                      </span>
                    </button>
                  </>
                )}
                {caps.can_export_financials && (
                  <button
                    type="button"
                    className="btn"
                    onClick={() => setConsolidationOpen(true)}
                    data-testid="open-consolidation-btn"
                  >
                    <Building2 size={13} />
                    <span>Group Consolidation</span>
                  </button>
                )}
                {(caps.can_manage_finance_master || caps.can_post_journal) && (
                  <button
                    type="button"
                    className="btn"
                    onClick={() => setTaxInfoOpen(true)}
                    data-testid="reports-company-tax-info-btn"
                  >
                    <Building2 size={13} />
                    <span>{isAgFarm ? "Farm Tax Info (EIN)" : "Company Tax Info (EIN)"}</span>
                  </button>
                )}
              </div>

              {/* Live Closed Periods List */}
              <div
                style={{
                  borderTop: "1px solid var(--border-hairline)",
                  paddingTop: 10,
                  display: "flex",
                  alignItems: "center",
                  gap: 8,
                  flexWrap: "wrap",
                }}
                data-testid="closed-periods-list"
              >
                <span style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-secondary)" }}>
                  Closed Periods ({closedPeriods.length}):
                </span>
                {closedPeriods.length === 0 ? (
                  <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    No periods locked yet — close a month or click Lock Prior Tax Year ({priorTaxYear}) once your CPA signs off.
                  </span>
                ) : (
                  closedPeriods.map((period) => (
                    <span key={period} className="badge badge-green mono" data-testid={`closed-period-${period}`}>
                      <Lock size={10} style={{ marginRight: 3 }} />
                      {period}
                    </span>
                  ))
                )}
              </div>
            </div>
          </div>

          <div className="grid-2">
            <div className="card">
              <div className="card-header">
                <h2 className="card-title">
                  <Download size={14} />
                  <span>CPA Year-End Tax Package &amp; Adjustments</span>
                </h2>
              </div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                <p style={{ margin: 0, fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                  Export a signed, balanced package for your CPA ({profileConfig.copy.taxScheduleLabel}) covering{" "}
                  <span className="mono">{fromDate}</span> to <span className="mono">{toDate}</span>, or import year-end adjusting entries back from your CPA&apos;s CSV.
                </p>
                <label
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    gap: 8,
                    fontSize: "var(--text-sm)",
                    cursor: "pointer",
                  }}
                  title="Include supplemental CPA schedules (Cash-to-Accrual Bridge, Form 4136 Fuel Credit, Form 943 Payroll, Loan/LOC Interest)"
                >
                  <input
                    type="checkbox"
                    checked={extendedZip}
                    onChange={(e) => setExtendedZip(e.target.checked)}
                    data-testid="cpa-zip-extended-toggle"
                  />
                  <span>Include Extended Schedules (Cash-Accrual Bridge, Fuel, Payroll &amp; Interest)</span>
                </label>
                {caps.can_post_journal && (
                  <label
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 8,
                      fontSize: "var(--text-sm)",
                      cursor: "pointer",
                    }}
                    title="Post imported CPA CSV entries into fiscal Period 13 for year-end audit adjustments even when periods 01-12 are closed"
                  >
                    <input
                      type="checkbox"
                      checked={cpaImportPeriod13}
                      onChange={(e) => setCpaImportPeriod13(e.target.checked)}
                      data-testid="cpa-import-period-13-toggle"
                    />
                    <span>Post as Period 13 (year-end CPA audit adjustment)</span>
                  </label>
                )}
                <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                  {caps.can_export_financials && (
                    <button
                      type="button"
                      className="btn btn-primary"
                      onClick={() => void handleDownloadCpaZip()}
                      disabled={downloadingZip}
                      data-testid="books-download-cpa-zip-btn"
                    >
                      <Download size={13} />
                      <span>{downloadingZip ? "Preparing package…" : "Send to CPA"}</span>
                    </button>
                  )}
                  {caps.can_post_journal && (
                    <label className="btn" style={{ cursor: "pointer" }}>
                      <Upload size={13} />
                      <span>Import CPA CSV</span>
                      <input
                        type="file"
                        accept=".csv,text/csv"
                        hidden
                        data-testid="cpa-import-csv-input"
                        onChange={(e) => {
                          const file = e.target.files?.[0] ?? null;
                          e.target.value = "";
                          void handleImportCpaCsv(file);
                        }}
                      />
                    </label>
                  )}
                  <button
                    type="button"
                    className="btn"
                    onClick={() => setReportTab("cash-accrual-bridge")}
                  >
                    Compare Cash vs Accrual
                  </button>
                </div>
              </div>
            </div>

            <div className="card">
              <div className="card-header">
                <h2 className="card-title">
                  <Archive size={14} />
                  <span>
                    {caps.can_restore_backup ? "Complete Local Backup & Restore" : "Complete Local Backup"}
                  </span>
                </h2>
              </div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                <p style={{ margin: 0, fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                  {caps.can_restore_backup ? (
                    <>
                      Download a portable, SHA-256 verified <span className="mono">.tar.gz</span> archive
                      of your company ledger and attached receipts, or restore a saved backup archive (a
                      safety snapshot is saved automatically before restoring).
                    </>
                  ) : (
                    <>
                      Download a portable, SHA-256 verified <span className="mono">.tar.gz</span> archive
                      of your company ledger and attached receipts for offline safekeeping.
                    </>
                  )}
                </p>
                <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                  {caps.can_download_backup && (
                    <button
                      type="button"
                      className="btn"
                      onClick={() => void handleDownloadBackup()}
                      disabled={downloadingBackup}
                      data-testid="cpa-download-backup-btn"
                    >
                      <Archive size={13} />
                      <span>{downloadingBackup ? "Saving backup…" : "Download backup"}</span>
                    </button>
                  )}
                  {caps.can_restore_backup && (
                    <label
                      className="btn"
                      style={{ cursor: "pointer" }}
                      data-testid="restore-backup-btn"
                    >
                      <Upload size={13} />
                      <span>Restore backup</span>
                      <input
                        type="file"
                        accept=".tar.gz,.tgz,application/gzip,application/x-gzip"
                        hidden
                        data-testid="restore-backup-file-input"
                        onChange={(e) => {
                          const file = e.target.files?.[0] ?? null;
                          e.currentTarget.value = "";
                          if (file) setPendingRestoreFile(file);
                        }}
                      />
                    </label>
                  )}
                </div>
              </div>
            </div>
          </div>
        </div>
      )}

      {reportTab === "schedule-f" && (() => {
        const RECEIVED_ONLY_LINES = new Set(["1a", "1b", "3a", "4a", "5b", "6a"]);
        const TAXABLE_SOURCE_PAIR: Record<string, string> = {
          "3b": "3a",
          "4b": "4a",
          "5c": "5b",
          "6b": "6a",
        };
        const partIAmountByLine = new Map<string, number>();
        for (const l of scheduleFModel?.partIIncome ?? []) {
          partIAmountByLine.set(l.line.trim().toLowerCase(), normalizeZero(l.amount));
        }
        const visiblePartI = (scheduleFModel?.partIIncome ?? []).filter((line) => {
          if (!hideZeroScheduleFLines) return true;
          const key = line.line.trim().toLowerCase();
          const pairSrc = TAXABLE_SOURCE_PAIR[key];
          const pairHasAmt = pairSrc ? Math.abs(partIAmountByLine.get(pairSrc) ?? 0) >= 0.005 : false;
          return Math.abs(normalizeZero(line.amount)) >= 0.005 || pairHasAmt;
        });
        const visiblePartII = (scheduleFModel?.partIIExpenses ?? []).filter(
          (line) => !hideZeroScheduleFLines || Math.abs(normalizeZero(line.amount)) >= 0.005,
        );
        return (
        <div data-testid="schedule-f-statement">
          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              flexWrap: "wrap",
              gap: 8,
              padding: "2px 0 10px",
            }}
          >
            <div style={{ display: "flex", alignItems: "baseline", gap: 12, flexWrap: "wrap" }}>
              <h2 style={{ margin: 0, fontSize: 15, fontWeight: 600, color: "var(--ink-primary)" }}>
                IRS Schedule F (Form 1040)
              </h2>
              {scheduleFModel && (
                <div className="inline-metric num" style={{ fontSize: 12.5 }}>
                  <span>
                    Gross income{" "}
                    <strong style={{ color: "var(--ink-primary)", fontWeight: 600 }}>
                      {formatMoney(scheduleFModel.grossFarmIncomeLine9)}
                    </strong>
                  </span>
                  <span aria-hidden="true">·</span>
                  <span>
                    Expenses{" "}
                    <strong style={{ color: "var(--ink-primary)", fontWeight: 600 }}>
                      {formatMoney(scheduleFModel.totalFarmExpensesLine33)}
                    </strong>
                  </span>
                  <span aria-hidden="true">·</span>
                  <span>
                    Net profit{" "}
                    <strong
                      className={
                        normalizeZero(scheduleFModel.netFarmProfitLine34) < 0 ? "money-neg" : "money-pos"
                      }
                      style={{ fontWeight: 600 }}
                    >
                      {formatMoney(scheduleFModel.netFarmProfitLine34)}
                    </strong>
                  </span>
                </div>
              )}
            </div>
            <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
              <button
                type="button"
                className="btn"
                onClick={() => setHideZeroScheduleFLines((v) => !v)}
                data-testid="schedule-f-hide-empty-btn"
              >
                {hideZeroScheduleFLines ? "Show all lines" : "Hide empty lines"}
              </button>
              <button
                type="button"
                className="btn"
                disabled={!scheduleFModel}
                onClick={handleExportScheduleFCsv}
                data-testid="schedule-f-export-csv-btn"
              >
                Export CSV
              </button>
              <button
                type="button"
                className="btn"
                disabled={!scheduleFModel}
                onClick={handlePrintScheduleF}
                data-testid="schedule-f-print-btn"
              >
                Print
              </button>
            </div>
          </div>
          {!scheduleFModel ? (
            renderLiveStateCardBody("IRS Schedule F", scheduleFQuery)
          ) : (
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th style={{ width: 64 }}>IRS Line</th>
                    <th>Description</th>
                    <th style={{ width: 190 }}>Accounts</th>
                    <th className="align-right" style={{ width: 118 }}>
                      Received
                    </th>
                    <th className="align-right" style={{ width: 132 }}>
                      Taxable
                    </th>
                  </tr>
                </thead>
                <tbody>
                  <tr className="stmt-section-row">
                    <td colSpan={5}>Part I — Farm income</td>
                  </tr>
                  {visiblePartI.length === 0 ? (
                    <tr>
                      <td colSpan={5} style={{ color: "var(--ink-muted)" }}>
                        No farm income posted in this tax period.
                      </td>
                    </tr>
                  ) : (
                    visiblePartI.map((line) => {
                      const lineKey = line.line.trim().toLowerCase();
                      const isZero = Math.abs(normalizeZero(line.amount)) < 0.005;
                      const isSubtotalLine = lineKey === "1c";
                      const isReceivedOnly = RECEIVED_ONLY_LINES.has(lineKey);
                      const sourcePairKey = TAXABLE_SOURCE_PAIR[lineKey];
                      const sourcePairAmount = sourcePairKey ? (partIAmountByLine.get(sourcePairKey) ?? 0) : 0;
                      const needsTaxableReview = Boolean(sourcePairKey && isZero && Math.abs(sourcePairAmount) >= 0.005);
                      const accountNames = line.accounts
                        .map((a) => a.accountName || a.accountCode)
                        .join(", ");
                      const accountTitle = line.accounts
                        .map((a) => (a.accountName ? `${a.accountCode} ${a.accountName}` : a.accountCode))
                        .join(", ");
                      return (
                        <tr
                          key={`sf-inc-${line.line}-${line.label}`}
                          style={
                            isSubtotalLine && !isZero
                              ? {
                                  background: "var(--bg-subtle)",
                                  fontWeight: 550,
                                  borderTop: "1px solid var(--line-default)",
                                }
                              : isSubtotalLine
                                ? {
                                    borderTop: "1px solid var(--line-subtle)",
                                  }
                                : undefined
                          }
                        >
                          <td className="num" style={{ color: "var(--ink-muted)" }}>
                            {line.line}
                          </td>
                          <td
                            style={
                              isSubtotalLine && !isZero
                                ? { fontWeight: 550 }
                                : isSubtotalLine || isReceivedOnly
                                  ? { color: "var(--ink-secondary)" }
                                  : undefined
                            }
                          >
                            {line.label}
                          </td>
                          <td
                            style={{
                              fontSize: 12,
                              color: accountNames ? "var(--ink-muted)" : "var(--ink-faint)",
                              maxWidth: 190,
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                            }}
                            title={accountTitle || undefined}
                          >
                            {accountNames || "—"}
                          </td>
                          <td
                            className="align-right money num"
                            style={{
                              color: isReceivedOnly
                                ? isZero
                                  ? "var(--ink-faint)"
                                  : "var(--ink-secondary)"
                                : "var(--ink-faint)",
                              fontWeight: 400,
                            }}
                          >
                            {isReceivedOnly ? formatMoney(line.amount) : "—"}
                          </td>
                          <td
                            className="align-right money num"
                            style={
                              isReceivedOnly
                                ? { color: "var(--ink-faint)", fontWeight: 400 }
                                : isZero
                                  ? { color: "var(--ink-faint)", fontWeight: 400 }
                                  : { color: "var(--ink-primary)", fontWeight: 550 }
                            }
                          >
                            {isReceivedOnly ? (
                              "—"
                            ) : needsTaxableReview ? (
                              <span
                                className="status-signal warn"
                                title={`Line ${sourcePairKey} shows ${formatMoney(sourcePairAmount)} received; confirm taxable portion on Line ${line.line}`}
                              >
                                <span className="dot" />
                                <span>Needs review</span>
                              </span>
                            ) : (
                              formatMoney(line.amount)
                            )}
                          </td>
                        </tr>
                      );
                    })
                  )}
                  <tr className="stmt-subtotal-row" data-testid="schedule-f-gross-income">
                    <td className="num">9</td>
                    <td colSpan={3}>Gross farm income</td>
                    <td className="align-right money num">
                      {formatMoney(scheduleFModel.grossFarmIncomeLine9)}
                    </td>
                  </tr>

                  <tr className="stmt-section-row">
                    <td colSpan={5}>Part II — Farm expenses</td>
                  </tr>
                  {visiblePartII.length === 0 ? (
                    <tr>
                      <td colSpan={5} style={{ color: "var(--ink-muted)" }}>
                        No farm expenses posted in this tax period.
                      </td>
                    </tr>
                  ) : (
                    visiblePartII.map((line) => {
                      const isZero = Math.abs(normalizeZero(line.amount)) < 0.005;
                      const accountNames = line.accounts
                        .map((a) => a.accountName || a.accountCode)
                        .join(", ");
                      const accountTitle = line.accounts
                        .map((a) => (a.accountName ? `${a.accountCode} ${a.accountName}` : a.accountCode))
                        .join(", ");
                      return (
                        <tr key={`sf-exp-${line.line}-${line.label}`}>
                          <td className="num" style={{ color: "var(--ink-muted)" }}>
                            {line.line}
                          </td>
                          <td>{line.label}</td>
                          <td
                            style={{
                              fontSize: 12,
                              color: accountNames ? "var(--ink-muted)" : "var(--ink-faint)",
                              maxWidth: 190,
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                            }}
                            title={accountTitle || undefined}
                          >
                            {accountNames || "—"}
                          </td>
                          <td className="align-right" style={{ color: "var(--ink-faint)" }}>
                            —
                          </td>
                          <td
                            className="align-right money num"
                            style={
                              isZero
                                ? { color: "var(--ink-faint)", fontWeight: 400 }
                                : { color: "var(--ink-primary)", fontWeight: 550 }
                            }
                          >
                            {formatMoney(line.amount)}
                          </td>
                        </tr>
                      );
                    })
                  )}
                  <tr className="stmt-subtotal-row" data-testid="schedule-f-total-expenses">
                    <td className="num">33</td>
                    <td colSpan={3}>Total farm expenses</td>
                    <td className="align-right money num">
                      {formatMoney(scheduleFModel.totalFarmExpensesLine33)}
                    </td>
                  </tr>

                  <tr className="stmt-grand-row" data-testid="schedule-f-net-profit">
                    <td className="num">34</td>
                    <td colSpan={3}>Net farm profit or (loss) — Subject to Schedule SE</td>
                    <td
                      className={`align-right money num ${
                        normalizeZero(scheduleFModel.netFarmProfitLine34) < 0 ? "money-neg" : "money-pos"
                      }`}
                    >
                      {formatMoney(scheduleFModel.netFarmProfitLine34)}
                    </td>
                  </tr>

                  <tr className="stmt-section-row" data-testid="schedule-f-form-4797-section">
                    <td colSpan={5}>
                      Form 4797 (Part I / Part III) — Breeding livestock &amp; machinery sales (not subject to SE tax)
                    </td>
                  </tr>
                  {scheduleFModel.form4797Dispositions.length === 0 ? (
                    <tr>
                      <td colSpan={5} style={{ color: "var(--ink-muted)" }}>
                        No Form 4797 capital asset or breeding livestock dispositions in this period.
                      </td>
                    </tr>
                  ) : (
                    scheduleFModel.form4797Dispositions.map((disp) => (
                      <tr key={`f4797-${disp.accountCode}-${disp.formPart}`}>
                        <td className="num" style={{ color: "var(--ink-muted)" }}>
                          {disp.accountCode}
                        </td>
                        <td>
                          <div style={{ fontWeight: 500 }}>{disp.accountName}</div>
                          <div style={{ fontSize: 11.5, color: "var(--ink-muted)" }}>{disp.taxLineHint}</div>
                        </td>
                        <td style={{ fontSize: 12, color: "var(--ink-muted)" }}>{disp.formPart}</td>
                        <td className="align-right" style={{ color: "var(--ink-faint)" }}>
                          —
                        </td>
                        <td
                          className={`align-right money num ${
                            normalizeZero(disp.netAmount) < 0 ? "money-neg" : ""
                          }`}
                        >
                          {formatMoney(disp.netAmount)}
                        </td>
                      </tr>
                    ))
                  )}
                  <tr className="stmt-subtotal-row" data-testid="schedule-f-form-4797-total">
                    <td className="num">4797</td>
                    <td colSpan={3}>Form 4797 net capital / Sec. 1231 / Sec. 1245 dispositions</td>
                    <td
                      className={`align-right money num ${
                        normalizeZero(scheduleFModel.form4797NetTotal) < 0 ? "money-neg" : ""
                      }`}
                    >
                      {formatMoney(scheduleFModel.form4797NetTotal)}
                    </td>
                  </tr>
                  <tr className="stmt-grand-row" data-testid="schedule-f-comprehensive-net">
                    <td />
                    <td colSpan={3}>Total comprehensive net income (Schedule F Line 34 + Form 4797)</td>
                    <td
                      className={`align-right money num ${
                        normalizeZero(scheduleFModel.totalComprehensiveNetIncome) < 0
                          ? "money-neg"
                          : "money-pos"
                      }`}
                    >
                      {formatMoney(scheduleFModel.totalComprehensiveNetIncome)}
                    </td>
                  </tr>
                </tbody>
              </table>
            </div>
          )}
        </div>
        );
      })()}

      {/* 1. Dynamic Line-by-Line Profit & Loss */}
      {reportTab === "pnl" && (
        <div className="card" data-testid="pnl-statement">
          <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
            <h2 className="card-title">
              Income Statement (P&amp;L) — {basis === "cash" ? "Cash Basis" : "Accrual Basis"}
            </h2>
            <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
              <span className="badge badge-teal num">
                {fromDate} – {toDate}
              </span>
              <button
                type="button"
                className="btn"
                disabled={!model}
                onClick={handleExportPnlCsv}
                data-testid="pnl-export-csv-btn"
              >
                <Download size={12} />
                <span>Export CSV</span>
              </button>
              <button
                type="button"
                className="btn"
                disabled={!model}
                onClick={handlePrintPnl}
                data-testid="pnl-print-btn"
              >
                <Printer size={12} />
                <span>Print</span>
              </button>
            </div>
          </div>
          {!model ? (
            renderLiveStateCardBody("Income Statement (P&L)", statementsQuery)
          ) : (
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th style={{ width: 92 }}>GL Code</th>
                    <th>Account Name</th>
                    <th className="align-right">Amount ({basis === "cash" ? "Cash" : "Accrual"})</th>
                  </tr>
                </thead>
                <tbody>
                  <tr className="stmt-section-row">
                    <td colSpan={3}>Revenue / Income ({formatAccountCount(model.revenue.length)})</td>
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
                    <td colSpan={3}>Cost of Goods Sold ({formatAccountCount(model.cogs.length)})</td>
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

                  {(model.variances.length > 0 || Math.abs(model.totalVariances) > 0.001) && (
                    <>
                      <tr className="stmt-section-row">
                        <td colSpan={3}>
                          Manufacturing &amp; Costing Variances ({formatAccountCount(model.variances.length)})
                        </td>
                      </tr>
                      {model.variances.map((line) => (
                        <tr key={line.code} onClick={() => inspectGlLine(line, "Variance")}>
                          <td className="mono">{line.code}</td>
                          <td>{line.name}</td>
                          <td className="align-right money">{formatMoney(line.amount)}</td>
                        </tr>
                      ))}
                      <tr className="stmt-subtotal-row" data-testid="pnl-total-variances">
                        <td />
                        <td>Total Variances</td>
                        <td className="align-right money">{formatMoney(model.totalVariances)}</td>
                      </tr>
                    </>
                  )}

                  <tr className="stmt-section-row">
                    <td colSpan={3}>Operating Expenses ({formatAccountCount(model.opex.length)})</td>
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

                  {(model.fx.length > 0 || Math.abs(model.totalFxGainLoss) > 0.001) && (
                    <>
                      <tr className="stmt-section-row">
                        <td colSpan={3}>FX Gain / (Loss) ({formatAccountCount(model.fx.length)})</td>
                      </tr>
                      {model.fx.map((line) => (
                        <tr key={line.code} onClick={() => inspectGlLine(line, "FX Gain / Loss")}>
                          <td className="mono">{line.code}</td>
                          <td>{line.name}</td>
                          <td className="align-right money">{formatMoney(line.amount)}</td>
                        </tr>
                      ))}
                      <tr className="stmt-subtotal-row" data-testid="pnl-total-fx">
                        <td />
                        <td>Total FX Gain / (Loss)</td>
                        <td className="align-right money">{formatMoney(model.totalFxGainLoss)}</td>
                      </tr>
                    </>
                  )}

                  <tr className="stmt-grand-row" data-testid="pnl-net-income">
                    <td />
                    <td>Net Income ({basis === "cash" ? "Cash Basis" : "Accrual Basis"})</td>
                    <td
                      className={`align-right money ${
                        normalizeZero(model.netIncome) < 0 ? "money-neg" : "money-pos"
                      }`}
                    >
                      {formatMoney(model.netIncome)}
                    </td>
                  </tr>
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}

      {/* 2. Full Expanded Balance Sheet */}
      {reportTab === "balance-sheet" && (
        <div className="card" data-testid="balance-sheet-statement">
          <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
            <h2 className="card-title">Full Expanded Balance Sheet (As Of {toDate})</h2>
            <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
              {model && (
                <span
                  className={`badge ${model.balanceSheetBasis === "cash" ? "badge-teal" : "badge-neutral"}`}
                  data-testid="bs-basis-badge"
                >
                  {model.balanceSheetBasis === "cash" ? "Cash Basis" : "Accrual Basis"}
                </span>
              )}
              {model && (
                <span className={`badge ${model.isBalanced ? "badge-green" : "badge-red"}`}>
                  <CheckCircle2 size={12} />
                  <span>
                    {model.isBalanced
                      ? "Balanced: Assets == Liabilities + Equity"
                      : "Imbalance Detected"}
                  </span>
                </span>
              )}
              <button
                type="button"
                className="btn"
                disabled={!model}
                onClick={handleExportBalanceSheetCsv}
                data-testid="bs-export-csv-btn"
              >
                <Download size={12} />
                <span>Export CSV</span>
              </button>
              <button
                type="button"
                className="btn"
                disabled={!model}
                onClick={handlePrintBalanceSheet}
                data-testid="bs-print-btn"
              >
                <Printer size={12} />
                <span>Print</span>
              </button>
            </div>
          </div>
          {!model ? (
            renderLiveStateCardBody("Balance Sheet", statementsQuery)
          ) : (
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

                  <tr className="stmt-section-row" data-testid="bs-current-liabilities-section">
                    <td colSpan={3}>
                      {isAgFarm
                        ? "Liabilities — Current (AP 2100, CC 2050, Operating LOC 2510/2310, Payroll & Tax 2200/2230)"
                        : "Liabilities — Current (AP 2100/2000, CC 2050, Tax 2200/2230, Tips 2250, LOC 2310/2510, Def Rev 2400)"}
                    </td>
                  </tr>
                  {model.currentLiabilities.map((l) => (
                    <tr key={l.code} data-testid={`bs-current-liab-${l.code}`} onClick={() => inspectGlLine(l, "Current Liability")}>
                      <td className="mono">{l.code}</td>
                      <td>{l.name}</td>
                      <td className="align-right money">{formatMoney(l.amount)}</td>
                    </tr>
                  ))}
                  <tr className="stmt-section-row" data-testid="bs-long-term-liabilities-section">
                    <td colSpan={3}>Liabilities — Long-Term Debt (Equipment &amp; Term Loans 2500 / 2520 / 2600)</td>
                  </tr>
                  {model.longTermLiabilities.map((l) => (
                    <tr key={l.code} data-testid={`bs-long-term-liab-${l.code}`} onClick={() => inspectGlLine(l, "Long-Term Liability")}>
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
                    <td colSpan={3}>
                      Equity (Capital 3000, Retained Earnings 3100, Owner&apos;s Draw 3300, Current Period Net Income)
                    </td>
                  </tr>
                  {model.otherEquityAccounts.map((e) => (
                    <tr key={e.code} onClick={() => inspectGlLine(e, "Equity")}>
                      <td className="mono">{e.code}</td>
                      <td>{e.name}</td>
                      <td className={`align-right money ${normalizeZero(e.amount) < 0 ? "money-neg" : ""}`}>
                        {formatMoney(e.amount)}
                      </td>
                    </tr>
                  ))}
                  {model.retainedEarningsAccounts.map((e, idx) => (
                    <tr key={e.code} onClick={() => inspectGlLine(e, "Equity")}>
                      <td className="mono">{e.code}</td>
                      <td>{e.name}</td>
                      <td
                        className={`align-right money ${normalizeZero(e.amount) < 0 ? "money-neg" : ""}`}
                        data-testid={idx === 0 ? "bs-retained-earnings" : undefined}
                      >
                        {formatMoney(e.amount)}
                      </td>
                    </tr>
                  ))}
                  <tr onClick={() => inspectGlLine({ code: "NI", name: "Current Period Net Income", amount: model.currentPeriodNetIncome }, "Equity")}>
                    <td className="mono">NET</td>
                    <td>Current Period Net Income</td>
                    <td
                      className={`align-right money ${
                        normalizeZero(model.currentPeriodNetIncome) < 0 ? "money-neg" : "money-pos"
                      }`}
                      data-testid="bs-current-period-net-income"
                    >
                      {formatMoney(model.currentPeriodNetIncome)}
                    </td>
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
          )}
        </div>
      )}

      {/* 3. Enterprise / Dimension P&L */}
      {reportTab === "dimension" && (
        <div className="card" data-testid="dimension-pnl-statement">
          <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
            <h2 className="card-title">Enterprise &amp; Profit Center P&amp;L</h2>
            <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
              <select
                className="select"
                style={{ width: 150 }}
                aria-label="Grouping dimension"
                value={dimensionKey}
                onChange={(e) => setDimensionKey(e.target.value)}
              >
                <option value="enterprise">Enterprise</option>
                <option value="class">Class</option>
                <option value="field_tract">Field / Tract</option>
                <option value="cost_center">Cost Center</option>
                <option value="wbs">Project / WBS</option>
              </select>
              <span className="badge badge-teal" data-testid="dimension-basis-pill">
                {DIMENSION_HUMAN_LABELS[dimensionKey] ?? "By Enterprise"} ·{" "}
                {basis === "cash" ? "Cash Basis" : "Accrual Basis"}
              </span>
              <button
                type="button"
                className="btn"
                disabled={!dimensionRows || dimensionRows.length === 0}
                onClick={handleExportDimensionCsv}
                data-testid="dim-export-csv-btn"
              >
                <Download size={12} />
                <span>Export CSV</span>
              </button>
              <button
                type="button"
                className="btn"
                disabled={!dimensionRows || dimensionRows.length === 0}
                onClick={handlePrintDimension}
                data-testid="dim-print-btn"
              >
                <Printer size={12} />
                <span>Print</span>
              </button>
            </div>
          </div>
          {dimensionRows === null ? (
            renderLiveStateCardBody("Enterprise P&L", dimensionPnlQuery)
          ) : (() => {
            const hasPhysicalMetrics = dimensionRows.some(
              (r) => r.physicalQty != null || r.avgPricePerUnit != null,
            );
            const showAcreageCols = dimensionKey === "enterprise";
            const colCount = 4 + (hasPhysicalMetrics ? 1 : 0) + (showAcreageCols ? 2 : 0);
            return (
              <div className="table-wrap">
                <table
                  className="data-table"
                  style={{ tableLayout: "fixed", width: "100%", fontSize: "12px" }}
                >
                  <thead>
                    <tr>
                      <th style={{ padding: "5px 5px", fontSize: "11px" }}>
                        {dimensionKey === "enterprise" ? "Enterprise" : "Profit Center"}
                      </th>
                      {showAcreageCols && (
                        <th className="align-right" style={{ width: 92, padding: "5px 5px", fontSize: "11px" }}>
                          Acres
                        </th>
                      )}
                      {showAcreageCols && (
                        <th className="align-right" style={{ width: 102, padding: "5px 5px", fontSize: "11px" }}>
                          $/Acre
                        </th>
                      )}
                      {hasPhysicalMetrics && (
                        <th className="align-right" style={{ width: 102, padding: "5px 5px", fontSize: "11px" }}>
                          Qty / $/Unit
                        </th>
                      )}
                      <th className="align-right" style={{ width: 94, padding: "5px 5px", fontSize: "11px" }}>
                        Rev
                      </th>
                      <th className="align-right" style={{ width: 94, padding: "5px 5px", fontSize: "11px" }}>
                        Exp
                      </th>
                      <th className="align-right" style={{ width: 96, padding: "5px 5px", fontSize: "11px" }}>
                        Net
                      </th>
                    </tr>
                  </thead>
                  <tbody>
                    {dimensionRows.length === 0 ? (
                      <tr>
                        <td colSpan={colCount} style={{ textAlign: "center", color: "var(--text-muted)", padding: 18 }}>
                          No tagged activity for{" "}
                          {DIMENSION_HUMAN_LABELS[dimensionKey] ?? dimensionKey} in {fromDate} →{" "}
                          {toDate}.
                        </td>
                      </tr>
                    ) : (
                      dimensionRows.map((row) => {
                        const unitSuffix = row.physicalUnit ? `/${row.physicalUnit}` : "";
                        const qtyLabel =
                          row.physicalQty != null
                            ? `${row.physicalQty.toLocaleString("en-US", { maximumFractionDigits: 2 })}${row.physicalUnit ? ` ${row.physicalUnit}` : ""}`
                            : "—";
                        const avgLabel =
                          row.avgPricePerUnit != null
                            ? `${formatMoney(row.avgPricePerUnit)}${unitSuffix}`
                            : "—";
                        const isEditingAcres = editingAcresKey === row.dimension;
                        const netPerAcreLabel =
                          row.netPerAcre != null ? `${formatMoney(row.netPerAcre)}/ac` : "—";
                        const revPerAcreLabel =
                          row.revenuePerAcre != null ? `Rev ${formatMoney(row.revenuePerAcre)}/ac` : null;
                        const totalExpenses = row.cogs + row.opex;
                        return (
                          <tr
                            key={row.dimension}
                            onClick={() =>
                              inspect({
                                id: `DIM-${row.dimension.slice(0, 12).toUpperCase().replace(/\W+/g, "-")}`,
                                kind: "Enterprise P&L",
                                area: "books",
                                title: row.dimension,
                                status: { label: row.netIncome >= 0 ? "Profitable" : "Net Loss", tone: row.netIncome >= 0 ? "green" : "red" },
                                deepLink: `bomcad://${activeTenant}/books/reports/dimension?dimension=${encodeURIComponent(dimensionKey)}`,
                                sections: [
                                  {
                                    title: "Enterprise Performance",
                                    items: [
                                      ...(row.acres != null
                                        ? [{ label: "Planted Acres", value: `${row.acres} ac`, mono: true }]
                                        : []),
                                      ...(row.revenuePerAcre != null
                                        ? [{ label: "Revenue / Acre", value: `${formatMoney(row.revenuePerAcre)}/ac`, mono: true }]
                                        : []),
                                      ...(row.netPerAcre != null
                                        ? [{ label: "Net / Acre", value: `${formatMoney(row.netPerAcre)}/ac`, mono: true }]
                                        : []),
                                      ...(row.physicalQty != null
                                        ? [{ label: "Physical Volume", value: qtyLabel, mono: true }]
                                        : []),
                                      ...(row.avgPricePerUnit != null
                                        ? [{ label: `Avg Price${unitSuffix}`, value: avgLabel, mono: true }]
                                        : []),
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
                            <td
                              style={{
                                padding: "5px 5px",
                                fontWeight: 600,
                                overflow: "hidden",
                                textOverflow: "ellipsis",
                                whiteSpace: "nowrap",
                              }}
                              title={row.dimension}
                            >
                              {row.dimension}
                            </td>
                            {showAcreageCols && (
                              <td
                                className="align-right"
                                style={{ padding: "5px 5px", overflow: "hidden" }}
                                onClick={(e) => e.stopPropagation()}
                              >
                                {isEditingAcres ? (
                                  <div style={{ display: "inline-flex", gap: 3, alignItems: "center", maxWidth: "100%" }}>
                                    <input
                                      type="number"
                                      step="any"
                                      min="0"
                                      className="input mono num"
                                      style={{
                                        width: 44,
                                        minWidth: 0,
                                        padding: "2px 3px",
                                        fontSize: "11px",
                                        textAlign: "right",
                                      }}
                                      value={editingAcresVal}
                                      onChange={(e) => setEditingAcresVal(e.target.value)}
                                      onKeyDown={(e) => {
                                        if (e.key === "Enter") {
                                          e.preventDefault();
                                          void handleSaveEnterpriseAcres(row.dimension);
                                        } else if (e.key === "Escape") {
                                          setEditingAcresKey(null);
                                        }
                                      }}
                                      aria-label={`Acres for ${row.dimension}`}
                                      data-testid={`enterprise-acres-input-${row.dimension}`}
                                      autoFocus
                                    />
                                    <button
                                      type="button"
                                      className="btn btn-primary"
                                      style={{ padding: "2px 4px", fontSize: "10.5px", whiteSpace: "nowrap" }}
                                      disabled={savingAcresKey === row.dimension}
                                      onClick={() => void handleSaveEnterpriseAcres(row.dimension)}
                                      data-testid={`enterprise-acres-save-${row.dimension}`}
                                    >
                                      {savingAcresKey === row.dimension ? "…" : "Save"}
                                    </button>
                                  </div>
                                ) : (
                                  <button
                                    type="button"
                                    className="btn btn-ghost mono num"
                                    style={{ padding: "2px 4px", fontSize: "11.5px", whiteSpace: "nowrap" }}
                                    onClick={() => {
                                      setEditingAcresKey(row.dimension);
                                      setEditingAcresVal(row.acres != null ? String(row.acres) : "");
                                    }}
                                    data-testid={`enterprise-acres-btn-${row.dimension}`}
                                    title="Click to edit planted acres for $/Acre calculation"
                                  >
                                    {row.acres != null
                                      ? `${row.acres.toLocaleString("en-US", { maximumFractionDigits: 2 })} ac`
                                      : "Set acres"}
                                  </button>
                                )}
                              </td>
                            )}
                            {showAcreageCols && (
                              <td
                                className="align-right money"
                                style={{ padding: "5px 5px", fontSize: "11.5px", overflow: "hidden" }}
                                data-testid={`enterprise-per-acre-${row.dimension}`}
                                title={revPerAcreLabel ? `${netPerAcreLabel} (${revPerAcreLabel})` : netPerAcreLabel}
                              >
                                <div
                                  className={row.netPerAcre != null ? (row.netPerAcre >= 0 ? "money-pos" : "money-neg") : ""}
                                  style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}
                                >
                                  {netPerAcreLabel}
                                </div>
                                {revPerAcreLabel && (
                                  <div
                                    style={{
                                      fontSize: "10px",
                                      color: "var(--text-muted)",
                                      overflow: "hidden",
                                      textOverflow: "ellipsis",
                                      whiteSpace: "nowrap",
                                    }}
                                  >
                                    {revPerAcreLabel}
                                  </div>
                                )}
                              </td>
                            )}
                            {hasPhysicalMetrics && (
                              <td
                                className="align-right"
                                style={{ padding: "5px 5px", fontSize: "11.5px", overflow: "hidden" }}
                                title={qtyLabel !== "—" || avgLabel !== "—" ? `${qtyLabel} · ${avgLabel}` : undefined}
                              >
                                <div
                                  className="mono num"
                                  style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}
                                >
                                  {qtyLabel}
                                </div>
                                {avgLabel !== "—" && (
                                  <div
                                    className="money"
                                    style={{
                                      fontSize: "10.5px",
                                      color: "var(--text-muted)",
                                      overflow: "hidden",
                                      textOverflow: "ellipsis",
                                      whiteSpace: "nowrap",
                                    }}
                                  >
                                    {avgLabel}
                                  </div>
                                )}
                              </td>
                            )}
                            <td
                              className="align-right money"
                              style={{
                                padding: "5px 5px",
                                fontSize: "11.5px",
                                overflow: "hidden",
                                textOverflow: "ellipsis",
                              }}
                              title={formatMoney(row.revenue)}
                            >
                              {formatMoney(row.revenue)}
                            </td>
                            <td
                              className="align-right money"
                              style={{ padding: "5px 5px", fontSize: "11.5px", overflow: "hidden" }}
                              title={`COGS ${formatMoney(row.cogs)} + OpEx ${formatMoney(row.opex)}`}
                            >
                              <div style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                                {formatMoney(totalExpenses)}
                              </div>
                              {row.cogs !== 0 && (
                                <div
                                  style={{
                                    fontSize: "10px",
                                    color: "var(--text-muted)",
                                    overflow: "hidden",
                                    textOverflow: "ellipsis",
                                    whiteSpace: "nowrap",
                                  }}
                                >
                                  COGS {formatMoney(row.cogs)}
                                </div>
                              )}
                            </td>
                            <td
                              className={`align-right money ${row.netIncome >= 0 ? "money-pos" : "money-neg"}`}
                              style={{
                                padding: "5px 5px",
                                fontSize: "11.5px",
                                fontWeight: 700,
                                overflow: "hidden",
                                textOverflow: "ellipsis",
                              }}
                              title={`Gross Margin ${formatMoney(row.grossMargin)} · Net Income ${formatMoney(row.netIncome)}`}
                            >
                              {formatMoney(row.netIncome)}
                            </td>
                          </tr>
                        );
                      })
                    )}
                  </tbody>
                </table>
              </div>
            );
          })()}
        </div>
      )}

      {/* 4. Multi-Bank Cash Flow */}
      {reportTab === "cash-flow" && (
        <div className="card" data-testid="cash-flow-statement">
          <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
            <h2 className="card-title">Multi-Bank Statement of Cash Flows</h2>
            <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
              {model && (
                <span className={`badge ${model.cashFlow.reconcilesToGl ? "badge-green" : "badge-red"}`}>
                  {model.cashFlow.reconcilesToGl ? "Reconciles to GL" : "GL Reconciliation Mismatch"}
                </span>
              )}
              <button
                type="button"
                className="btn"
                disabled={!model}
                onClick={handleExportCashFlowCsv}
                data-testid="cf-export-csv-btn"
              >
                <Download size={12} />
                <span>Export CSV</span>
              </button>
              <button
                type="button"
                className="btn"
                disabled={!model}
                onClick={handlePrintCashFlow}
                data-testid="cf-print-btn"
              >
                <Printer size={12} />
                <span>Print</span>
              </button>
            </div>
          </div>
          {!model ? (
            renderLiveStateCardBody("Statement of Cash Flows", statementsQuery)
          ) : (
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
          )}
        </div>
      )}

      {/* 5. Cash-to-Accrual Bridge */}
      {reportTab === "cash-accrual-bridge" && (
        <div className="card" data-testid="cash-accrual-bridge-statement">
          <div className="card-header">
            <h2 className="card-title">
              <ArrowLeftRight size={14} />
              <span>Cash-to-Accrual P&L Bridge ({fromDate} → {toDate})</span>
            </h2>
            <span className="badge badge-teal mono">Schedule M-1 / CPA Tax Tie-Out</span>
          </div>
          {!bridgeModels.accrual || !bridgeModels.cash ? (
            renderLiveStateCardBody(
              "Cash-to-Accrual Bridge",
              bridgeAccrualQuery.error ? bridgeAccrualQuery : bridgeCashQuery,
            )
          ) : (
            <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <div className="card-body kpi-grid" style={{ paddingBottom: 0 }}>
                <div className="kpi-card">
                  <span className="kpi-label">Accrual Net Income (GAAP)</span>
                  <span className="kpi-value mono num">{formatMoney(bridgeModels.accrual.netIncome)}</span>
                  <span className="kpi-sub">Rev {formatMoney(bridgeModels.accrual.totalRevenue)}</span>
                </div>
                <div className="kpi-card">
                  <span className="kpi-label">IRS Cash Basis Net Income</span>
                  <span className="kpi-value mono num">{formatMoney(bridgeModels.cash.netIncome)}</span>
                  <span className="kpi-sub">Rev {formatMoney(bridgeModels.cash.totalRevenue)}</span>
                </div>
                <div className="kpi-card">
                  <span className="kpi-label">Net Cash − Accrual Timing Bridge</span>
                  <span
                    className={`kpi-value mono num ${
                      bridgeModels.cash.netIncome - bridgeModels.accrual.netIncome >= 0
                        ? "money-pos"
                        : "money-neg"
                    }`}
                  >
                    {formatMoney(bridgeModels.cash.netIncome - bridgeModels.accrual.netIncome, "USD", true)}
                  </span>
                  <span className="kpi-sub">AR / AP / Deferred Revenue timing delta</span>
                </div>
              </div>
              <div className="table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th style={{ width: 90 }}>GL Code</th>
                      <th>Account</th>
                      <th>Section</th>
                      <th className="align-right">Accrual</th>
                      <th className="align-right">IRS Cash</th>
                      <th className="align-right">Bridge (Cash − Accrual)</th>
                    </tr>
                  </thead>
                  <tbody>
                    {bridgeAccountRows.map((row) => {
                      const diff = row.cash - row.accrual;
                      return (
                        <tr key={`${row.section}-${row.code}`}>
                          <td className="mono">{row.code}</td>
                          <td>{row.name}</td>
                          <td><span className="badge badge-neutral">{row.section}</span></td>
                          <td className="align-right money">{formatMoney(row.accrual)}</td>
                          <td className="align-right money">{formatMoney(row.cash)}</td>
                          <td className={`align-right money ${Math.abs(diff) > 0.005 ? (diff > 0 ? "money-pos" : "money-neg") : ""}`}>
                            {formatMoney(diff, "USD", true)}
                          </td>
                        </tr>
                      );
                    })}
                    <tr className="stmt-grand-row">
                      <td colSpan={3}>Net Income Bridge</td>
                      <td className="align-right money">{formatMoney(bridgeModels.accrual.netIncome)}</td>
                      <td className="align-right money">{formatMoney(bridgeModels.cash.netIncome)}</td>
                      <td className="align-right money">
                        {formatMoney(bridgeModels.cash.netIncome - bridgeModels.accrual.netIncome, "USD", true)}
                      </td>
                    </tr>
                  </tbody>
                </table>
              </div>
            </div>
          )}
        </div>
      )}

      {/* 6. Trial Balance */}
      {reportTab === "trial-balance" && (
        <div className="card" data-testid="trial-balance-statement">
          <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
            <h2 className="card-title">Trial Balance ({toDate})</h2>
            <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
              {trialBalanceModel && (
                <span className={`badge ${trialBalanceModel.isBalanced ? "badge-green" : "badge-red"}`}>
                  {trialBalanceModel.isBalanced ? "Debits == Credits" : "Trial Balance Imbalance"}
                </span>
              )}
              <button
                type="button"
                className="btn"
                disabled={!trialBalanceModel}
                onClick={handleExportTrialBalanceCsv}
                data-testid="tb-export-csv-btn"
              >
                <Download size={12} />
                <span>Export CSV</span>
              </button>
              <button
                type="button"
                className="btn"
                disabled={!trialBalanceModel}
                onClick={handlePrintTrialBalance}
                data-testid="tb-print-btn"
              >
                <Printer size={12} />
                <span>Print</span>
              </button>
            </div>
          </div>
          {!trialBalanceModel ? (
            renderLiveStateCardBody("Trial Balance", trialBalanceQuery)
          ) : (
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
          )}
        </div>
      )}

      {/* 7. 100% LIVE SAP HANA Dual-Ledger, FBL1N/FBL5N, MRBR/WRX, CO/AA/CKM3N, Treasury & Change Audit */}
      {showHanaTab && reportTab === "hana-finance" && (
        <div data-testid="hana-finance-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          {/* Dynamic Company / As-Of / Ledger Switcher + Inner Close Views */}
          <div className="card">
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 10 }}>
                <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                  <span className="mono" style={{ fontSize: "var(--text-xs)", fontWeight: 700, color: "var(--text-muted)" }}>
                    COMPANY (BUKRS):
                  </span>
                  <select
                    className="select mono"
                    style={{ width: 130 }}
                    aria-label="HANA Company Code"
                    data-testid="hana-company-select"
                    value={effectiveHanaCompany}
                    onChange={(e) => setSelectedHanaCompany(e.target.value)}
                  >
                    {hanaCompanyOptions.length === 0 ? (
                      <option value="">Auto</option>
                    ) : (
                      hanaCompanyOptions.map((co) => (
                        <option key={co} value={co}>
                          {co}
                        </option>
                      ))
                    )}
                  </select>

                  <span className="mono" style={{ fontSize: "var(--text-xs)", fontWeight: 700, color: "var(--text-muted)" }}>
                    AS OF:
                  </span>
                  <input
                    type="date"
                    className="input mono"
                    style={{ width: 136 }}
                    aria-label="HANA As-Of Date"
                    value={effectiveHanaAsOf}
                    onChange={(e) => setHanaAsOfDate(e.target.value)}
                  />

                  <span className="mono" style={{ fontSize: "var(--text-xs)", fontWeight: 700, color: "var(--text-muted)" }}>
                    LEDGER (RLDNR):
                  </span>
                  <div className="segmented" role="group" aria-label="Accounting ledger">
                    <button
                      type="button"
                      data-testid="ledger-0l-btn"
                      className={hanaLedger === "0L" ? "active" : ""}
                      onClick={() => setHanaLedger("0L")}
                    >
                      0L IFRS
                    </button>
                    <button
                      type="button"
                      data-testid="ledger-2l-btn"
                      className={hanaLedger === "2L" ? "active" : ""}
                      onClick={() => setHanaLedger("2L")}
                    >
                      2L US GAAP
                    </button>
                    <button
                      type="button"
                      data-testid="ledger-compare-btn"
                      className={hanaLedger === "compare" ? "active" : ""}
                      onClick={() => setHanaLedger("compare")}
                    >
                      Compare 0L vs 2L
                    </button>
                  </div>
                </div>
              </div>

              <div className="segmented" role="group" aria-label="HANA Close Subviews" style={{ flexWrap: "wrap" }}>
                <button
                  type="button"
                  data-testid="hana-subview-ledgers"
                  className={hanaSubView === "ledgers" ? "active" : ""}
                  onClick={() => setHanaSubView("ledgers")}
                >
                  Dual-Ledger TB & Consol BS
                </button>
                <button
                  type="button"
                  data-testid="hana-subview-fbl1n"
                  className={hanaSubView === "fbl1n" ? "active" : ""}
                  onClick={() => setHanaSubView("fbl1n")}
                >
                  {isLiveServerConnected ? "FBL1N / FBL5N Open Items" : "FBL1N AP Open (BK-JP)"}
                </button>
                <button
                  type="button"
                  data-testid="hana-subview-mrbr"
                  className={hanaSubView === "mrbr" ? "active" : ""}
                  onClick={() => setHanaSubView("mrbr")}
                >
                  MRBR & 2110 WRX
                </button>
                <button
                  type="button"
                  data-testid="hana-subview-controlling"
                  className={hanaSubView === "controlling" ? "active" : ""}
                  onClick={() => setHanaSubView("controlling")}
                >
                  CO P&L · Assets · CKM3N
                </button>
                <button
                  type="button"
                  data-testid="hana-subview-treasury"
                  className={hanaSubView === "treasury" ? "active" : ""}
                  onClick={() => setHanaSubView("treasury")}
                >
                  <Landmark size={12} />
                  <span>Treasury & Fiscal</span>
                </button>
                <button
                  type="button"
                  data-testid="hana-subview-change-audit"
                  className={hanaSubView === "change-audit" ? "active" : ""}
                  onClick={() => setHanaSubView("change-audit")}
                >
                  <History size={12} />
                  <span>Change Audit (CDPOS)</span>
                </button>
              </div>
            </div>
          </div>

          {/* HANA Subview 1: Dual-Ledger TB & Consolidated BS */}
          {hanaSubView === "ledgers" && (
            <>
              <div className="card" data-testid="hana-dual-ledger-tb">
                <div className="card-header">
                  <h2 className="card-title">
                    <Scale size={14} />
                    <span>
                      {activeHanaCompanyLabel} Universal Journal Trial Balance —{" "}
                      {hanaLedger === "0L"
                        ? "Ledger 0L IFRS"
                        : hanaLedger === "2L"
                          ? "Ledger 2L US GAAP / HGB"
                          : "Compare 0L IFRS vs 2L US GAAP"}
                    </span>
                  </h2>
                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                    <span className="badge badge-green mono num" data-testid="hana-tb-delta-badge">
                      <CheckCircle2 size={12} />
                      <span>
                        Trial Balance Δ = {hanaLedgerTotals.deltaHsl.toFixed(2)} (HSL & KSL)
                      </span>
                    </span>
                    <span className="badge badge-teal mono">Zero 0L/2L Double-Count</span>
                  </div>
                </div>
                {isLiveServerConnected && !hanaLedgersQuery.data ? (
                  renderLiveStateCardBody("HANA Dual-Ledger Trial Balance", hanaLedgersQuery)
                ) : (
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>RACCT</th>
                          <th>Account Name</th>
                          <th>Type</th>
                          {hanaLedger === "compare" ? (
                            <>
                              <th className="align-right">0L IFRS ({hanaFunctionalCurrency})</th>
                              <th className="align-right">2L US GAAP ({hanaFunctionalCurrency})</th>
                              <th className="align-right">Delta (0L − 2L)</th>
                            </>
                          ) : (
                            <>
                              <th className="align-right">HSL ({hanaLedger} · {hanaFunctionalCurrency})</th>
                              <th className="align-right">KSL Group ({hanaLedger} · {hanaGroupCurrency})</th>
                              <th>Ledger Treatment</th>
                            </>
                          )}
                        </tr>
                      </thead>
                      <tbody>
                        {hanaLedgerRows.length === 0 ? (
                          <tr>
                            <td colSpan={6} style={{ textAlign: "center", color: "var(--text-muted)", padding: 16 }}>
                              No ACDOCA trial balance rows for {activeHanaCompanyLabel} as of {effectiveHanaAsOf}.
                            </td>
                          </tr>
                        ) : (
                          <>
                            {hanaLedgerRows.map((row) => {
                              const valHsl = hanaLedger === "2L" ? row.ledger2lHsl : row.ledger0lHsl;
                              const valKsl = hanaLedger === "2L" ? row.ledger2lKsl : row.ledger0lKsl;
                              const diffHsl = row.ledger0lHsl - row.ledger2lHsl;
                              return (
                                <tr
                                  key={row.racct}
                                  data-testid={`hana-tb-row-${row.racct}`}
                                  onClick={() =>
                                    inspect({
                                      id: `ACDOCA-${hanaLedger}-${row.racct}`,
                                      kind: `ACDOCA · Ledger ${hanaLedger}`,
                                      area: "books",
                                      title: `${row.racct} ${row.name}`,
                                      status: { label: "Trial Balance Δ = 0.00", tone: "green" },
                                      deepLink: `bomcad://${activeTenant}/books/reports/hana/${effectiveHanaCompany}/${hanaLedger}/${row.racct}`,
                                      hanaLineageRef: { entity: "journal_entry", id: row.docRef || row.racct },
                                      sapLineage: {
                                        sourceTable: "ACDOCA / FINSC_LEDGER / SKA1",
                                        sapKey: `${hanaLedger === "compare" ? "0L+2L" : hanaLedger} / ${effectiveHanaCompany} / ${row.docRef} / ${row.racct}`,
                                        mandt: hanaMandtLabel,
                                        scalingNote: `HSL ${formatMoney(valHsl, hanaFunctionalCurrency)} · KSL ${formatMoney(valKsl, hanaGroupCurrency)}`,
                                        zzExtensions: {
                                          RLDNR: hanaLedger === "compare" ? "0L vs 2L" : hanaLedger,
                                          ...(!isLiveServerConnected ? { ZZ_PRODUCT_LINE: "ACTUATORS" } : {}),
                                        },
                                      },
                                      sections: [
                                        {
                                          title: "Parallel Ledger Balances",
                                          items: [
                                            { label: `0L IFRS (${hanaFunctionalCurrency})`, value: formatMoney(row.ledger0lHsl, hanaFunctionalCurrency), mono: true },
                                            { label: `2L US GAAP (${hanaFunctionalCurrency})`, value: formatMoney(row.ledger2lHsl, hanaFunctionalCurrency), mono: true },
                                            { label: "0L vs 2L Delta", value: formatMoney(diffHsl, hanaFunctionalCurrency, true), mono: true },
                                            { label: "Note", value: row.note },
                                          ],
                                        },
                                      ],
                                    })
                                  }
                                >
                                  <td className="mono" style={{ fontWeight: 700 }}>{row.racct}</td>
                                  <td>{row.name}</td>
                                  <td><span className="badge badge-neutral">{row.type}</span></td>
                                  {hanaLedger === "compare" ? (
                                    <>
                                      <td className="align-right money">{formatMoney(row.ledger0lHsl, hanaFunctionalCurrency)}</td>
                                      <td className="align-right money">{formatMoney(row.ledger2lHsl, hanaFunctionalCurrency)}</td>
                                      <td
                                        className={`align-right money ${diffHsl !== 0 ? "money-neg" : ""}`}
                                        style={{ fontWeight: diffHsl !== 0 ? 700 : 500 }}
                                      >
                                        {formatMoney(diffHsl, hanaFunctionalCurrency, true)}
                                      </td>
                                    </>
                                  ) : (
                                    <>
                                      <td className="align-right money" style={{ fontWeight: 700 }}>
                                        {formatMoney(valHsl, hanaFunctionalCurrency)}
                                      </td>
                                      <td className="align-right money">{formatMoney(valKsl, hanaGroupCurrency)}</td>
                                      <td style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                                        {row.note}
                                      </td>
                                    </>
                                  )}
                                </tr>
                              );
                            })}
                            {hanaLedger !== "compare" && (
                              <tr className="stmt-grand-row">
                                <td />
                                <td colSpan={2}>
                                  Ledger {hanaLedger} Debits == Credits ({formatMoney(hanaLedgerTotals.drHsl, hanaFunctionalCurrency)})
                                </td>
                                <td className="align-right money money-pos">
                                  Δ {formatMoney(hanaLedgerTotals.deltaHsl, hanaFunctionalCurrency)}
                                </td>
                                <td className="align-right money money-pos">
                                  Δ {formatMoney(hanaLedgerTotals.deltaKsl, hanaGroupCurrency)}
                                </td>
                                <td className="mono" style={{ fontSize: "var(--text-xs)" }}>Zero 0L/2L Double-Count</td>
                              </tr>
                            )}
                          </>
                        )}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>

              {/* 0L Consolidated Balance Sheet */}
              <div className="card" data-testid="hana-consolidated-bs">
                {!isLiveServerConnected ? (
                  <>
                    <div className="card-header">
                      <h2 className="card-title">
                        <Building2 size={14} />
                        <span>0L IFRS Group Consolidated Balance Sheet (USD · RASSC Intercompany Elimination)</span>
                      </h2>
                      <span className="badge badge-green mono">
                        Consolidated Δ = {BKQ_CONSOLIDATED_BS_0L.balanceDeltaUsd} (Assets == Liab + Eq)
                      </span>
                    </div>
                    <div className="card-body kpi-grid">
                      <div className="kpi-card">
                        <span className="kpi-label">RASSC Trading Partner Pair</span>
                        <span className="kpi-value mono" style={{ fontSize: "var(--text-md)" }}>
                          {BKQ_CONSOLIDATED_BS_0L.tradingPartnerPair}
                        </span>
                        <span className="kpi-sub">IC Rev/COGS Eliminated: {BKQ_CONSOLIDATED_BS_0L.icRevCogsEliminatedEur}</span>
                      </div>
                      <div className="kpi-card">
                        <span className="kpi-label">Unrealized IC Profit Eliminated</span>
                        <span className="kpi-value mono num" style={{ color: "var(--accent)" }}>
                          {BKQ_CONSOLIDATED_BS_0L.icProfitEliminatedUsd}
                        </span>
                        <span className="kpi-sub">{BKQ_CONSOLIDATED_BS_0L.icUnrealizedProfitDetail}</span>
                      </div>
                      <div className="kpi-card">
                        <span className="kpi-label">Consolidated Total Assets</span>
                        <span className="kpi-value mono num">{BKQ_CONSOLIDATED_BS_0L.totalAssetsUsd}</span>
                        <span className="kpi-sub mono">
                          Liab {BKQ_CONSOLIDATED_BS_0L.totalLiabilitiesUsd} + Eq {BKQ_CONSOLIDATED_BS_0L.totalEquityUsd}
                        </span>
                      </div>
                      <div className="kpi-card">
                        <span className="kpi-label">CTA 3200 & Tie-Out</span>
                        <span className="kpi-value mono num" style={{ color: "var(--status-green)" }}>
                          Δ {BKQ_CONSOLIDATED_BS_0L.balanceDeltaUsd}
                        </span>
                        <span className="kpi-sub mono">CTA 3200: {BKQ_CONSOLIDATED_BS_0L.cta3200Usd} · FX 1.085</span>
                      </div>
                    </div>
                  </>
                ) : liveHanaConsolidation ? (
                  <>
                    <div className="card-header">
                      <h2 className="card-title">
                        <Building2 size={14} />
                        <span>
                          0L Group Consolidated Balance Sheet ({liveHanaConsolidation.reportingCurrency} ·{" "}
                          {liveHanaConsolidation.entities.join(", ") || effectiveHanaCompany})
                        </span>
                      </h2>
                      <span
                        className={`badge mono ${liveHanaConsolidation.isBalanced ? "badge-green" : "badge-red"}`}
                      >
                        Consolidated Δ = {formatMoney(liveHanaConsolidation.balanceDiff, liveHanaConsolidation.reportingCurrency)} (Assets == Liab + Eq)
                      </span>
                    </div>
                    <div className="card-body kpi-grid">
                      <div className="kpi-card">
                        <span className="kpi-label">IC Revenue / AR-AP Eliminated</span>
                        <span className="kpi-value mono num">
                          {formatMoney(liveHanaConsolidation.icRevElim, liveHanaConsolidation.reportingCurrency)}
                        </span>
                        <span className="kpi-sub mono">
                          IC AR/AP: {formatMoney(liveHanaConsolidation.icArApElim, liveHanaConsolidation.reportingCurrency)} · {liveHanaConsolidation.eliminationsCount} pairs
                        </span>
                      </div>
                      <div className="kpi-card">
                        <span className="kpi-label">Unrealized IC Profit Eliminated</span>
                        <span className="kpi-value mono num" style={{ color: "var(--accent)" }}>
                          {formatMoney(liveHanaConsolidation.icProfitTotal, liveHanaConsolidation.reportingCurrency)}
                        </span>
                        <span className="kpi-sub mono">
                          {liveHanaConsolidation.icProfitElims.length} unsold inventory elimination(s)
                        </span>
                      </div>
                      <div className="kpi-card">
                        <span className="kpi-label">Consolidated Total Assets</span>
                        <span className="kpi-value mono num">
                          {formatMoney(liveHanaConsolidation.totalAssets, liveHanaConsolidation.reportingCurrency)}
                        </span>
                        <span className="kpi-sub mono">
                          Liab {formatMoney(liveHanaConsolidation.totalLiabilities, liveHanaConsolidation.reportingCurrency)} + Eq{" "}
                          {formatMoney(liveHanaConsolidation.totalEquity, liveHanaConsolidation.reportingCurrency)}
                        </span>
                      </div>
                      <div className="kpi-card">
                        <span className="kpi-label">CTA 3200 & Tie-Out</span>
                        <span className="kpi-value mono num" style={{ color: "var(--status-green)" }}>
                          Δ {formatMoney(liveHanaConsolidation.balanceDiff, liveHanaConsolidation.reportingCurrency)}
                        </span>
                        <span className="kpi-sub mono">
                          CTA 3200: {formatMoney(liveHanaConsolidation.ctaTotal, liveHanaConsolidation.reportingCurrency)}
                        </span>
                      </div>
                    </div>
                  </>
                ) : (
                  <div className="card-body" style={{ color: "var(--text-muted)" }}>
                    {hanaLedgersQuery.isLoading
                      ? "Computing live group consolidation…"
                      : "No group consolidation summary returned for this HANA snapshot."}
                  </div>
                )}
              </div>
            </>
          )}

          {/* HANA Subview 2: FBL1N (AP) / FBL5N (AR) Open & Residual Items */}
          {hanaSubView === "fbl1n" && (
            <div className="card" data-testid="hana-fbl1n-panel">
              {!isLiveServerConnected ? (
                <>
                  <div className="card-header">
                    <h2 className="card-title">
                      <Layers size={14} />
                      <span>FBL1N AP Open & Residual Items — BK-JP (3000 · JPY · TCURX ×100 Verified)</span>
                    </h2>
                    <span className="badge badge-teal mono">Residual Open: $4,000.00 / ¥617,000</span>
                  </div>
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>Doc / Line</th>
                          <th>Type</th>
                          <th>Date</th>
                          <th>Vendor / Account</th>
                          <th>Clearing Status (AUGBL / REBZG)</th>
                          <th className="align-right">WSL (USD)</th>
                          <th className="align-right">HSL (JPY)</th>
                          <th className="align-right">KSL (USD)</th>
                        </tr>
                      </thead>
                      <tbody>
                        {BKQ_JP_FBL1N_ITEMS.map((item) => (
                          <tr
                            key={`${item.belnr}-${item.buzei}`}
                            data-testid={`fbl1n-row-${item.belnr}-${item.buzei}`}
                            onClick={() =>
                              inspect({
                                id: `${item.belnr}/${item.buzei}`,
                                kind: `ACDOCA FBL1N · ${item.status}`,
                                area: "books",
                                title: `${item.vendor} (${item.blart})`,
                                status: {
                                  label: item.status,
                                  tone: item.status === "CLEARED" ? "green" : item.status === "OPEN RESIDUAL" ? "orange" : "blue",
                                },
                                deepLink: `bomcad://${activeTenant}/books/reports/fbl1n/3000/${item.belnr}/${item.buzei}`,
                                sapLineage: {
                                  sourceTable: "ACDOCA / BKPF",
                                  sapKey: `0L / 3000 / 2026 / ${item.belnr} / ${item.buzei}`,
                                  mandt: "100",
                                  scalingNote: item.scalingNote,
                                  zzExtensions: {
                                    REBZG: item.rebzg,
                                    ...(item.augbl ? { AUGBL: item.augbl } : {}),
                                    ZZ_PRODUCT_LINE: "ACTUATORS",
                                  },
                                },
                                sections: [
                                  {
                                    title: "3-Currency Settlement Details",
                                    items: [
                                      { label: "WSL Transaction", value: item.wslUsd, mono: true },
                                      { label: "HSL Local (JPY)", value: item.hslJpy, mono: true },
                                      { label: "KSL Group (USD)", value: item.kslUsd, mono: true },
                                      { label: "Detail", value: item.note },
                                    ],
                                  },
                                ],
                              })
                            }
                          >
                            <td className="mono" style={{ fontWeight: 700 }}>{item.belnr}/{item.buzei}</td>
                            <td className="mono">{item.blart}</td>
                            <td className="mono">{item.budat}</td>
                            <td>{item.vendor}</td>
                            <td>
                              {item.status === "CLEARED" ? (
                                <span className="badge badge-green mono">
                                  CLEARED (AUGBL {item.augbl} · {item.augdt})
                                </span>
                              ) : item.status === "OPEN RESIDUAL" ? (
                                <span className="badge badge-orange mono">
                                  OPEN RESIDUAL · REBZG {item.rebzg}
                                </span>
                              ) : (
                                <span className="badge badge-blue mono">FX LOSS · GL 6100</span>
                              )}
                            </td>
                            <td className="align-right money">{item.wslUsd}</td>
                            <td className="align-right money" style={{ fontWeight: 700 }}>{item.hslJpy}</td>
                            <td className="align-right money">{item.kslUsd}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </>
              ) : (
                <>
                  <div className="card-header">
                    <h2 className="card-title">
                      <Layers size={14} />
                      <span>
                        {openItemsKind === "fbl5n" ? "FBL5N AR" : "FBL1N AP"} Open & Residual Items — {activeHanaCompanyLabel}
                      </span>
                    </h2>
                    <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                      <div className="segmented" role="group" aria-label="Open item subledger">
                        <button
                          type="button"
                          className={openItemsKind === "fbl1n" ? "active" : ""}
                          onClick={() => setOpenItemsKind("fbl1n")}
                        >
                          FBL1N (AP)
                        </button>
                        <button
                          type="button"
                          className={openItemsKind === "fbl5n" ? "active" : ""}
                          onClick={() => setOpenItemsKind("fbl5n")}
                        >
                          FBL5N (AR)
                        </button>
                      </div>
                      {liveOpenItemsReport && (
                        <span className={`badge mono ${liveOpenItemsReport.reconcilesToGl ? "badge-green" : "badge-orange"}`}>
                          Open: {formatMoney(liveOpenItemsReport.totalOpenFn, liveOpenItemsReport.functionalCurrency)} ·{" "}
                          {liveOpenItemsReport.openCount} open / {liveOpenItemsReport.residualCount} residual
                        </span>
                      )}
                    </div>
                  </div>
                  {!liveOpenItemsReport ? (
                    renderLiveStateCardBody("HANA Open Items", hanaLedgersQuery)
                  ) : (
                    <div className="table-wrap">
                      <table className="data-table">
                        <thead>
                          <tr>
                            <th>Doc / Line</th>
                            <th>Type</th>
                            <th>Date</th>
                            <th>Party / GL</th>
                            <th>Clearing Status (AUGBL / REBZG)</th>
                            <th className="align-right">WSL (Tx)</th>
                            <th className="align-right">HSL ({liveOpenItemsReport.functionalCurrency})</th>
                            <th className="align-right">KSL ({hanaGroupCurrency})</th>
                          </tr>
                        </thead>
                        <tbody>
                          {liveOpenItemsReport.items.length === 0 ? (
                            <tr>
                              <td colSpan={8} style={{ textAlign: "center", color: "var(--text-muted)", padding: 16 }}>
                                No {openItemsKind.toUpperCase()} items for company {liveOpenItemsReport.company}.
                              </td>
                            </tr>
                          ) : (
                            liveOpenItemsReport.items.map((item) => (
                              <tr
                                key={`${item.belnr}-${item.buzei}-${item.entryId}`}
                                onClick={() =>
                                  inspect({
                                    id: `${item.belnr}/${item.buzei}`,
                                    kind: `ACDOCA ${openItemsKind.toUpperCase()} · ${item.status.toUpperCase()}`,
                                    area: "books",
                                    title: `${item.party} (${item.blart})`,
                                    status: {
                                      label: item.status.toUpperCase(),
                                      tone: item.status === "cleared" ? "green" : item.status === "residual" ? "orange" : "blue",
                                    },
                                    deepLink: `bomcad://${activeTenant}/books/reports/${openItemsKind}/${liveOpenItemsReport.company}/${item.belnr}/${item.buzei}`,
                                    hanaLineageRef: { entity: "journal_entry", id: item.belnr },
                                    sapLineage: {
                                      sourceTable: "ACDOCA / BKPF",
                                      sapKey: `0L / ${liveOpenItemsReport.company} / ${item.belnr} / ${item.buzei}`,
                                      mandt: hanaMandtLabel,
                                      zzExtensions: {
                                        ...(item.rebzg ? { REBZG: item.rebzg } : {}),
                                        ...(item.augbl ? { AUGBL: item.augbl } : {}),
                                      },
                                    },
                                    sections: [
                                      {
                                        title: "Settlement Details",
                                        items: [
                                          { label: "WSL Transaction", value: formatMoney(item.txAmount, item.txCurrency), mono: true },
                                          { label: "HSL Local", value: formatMoney(item.fnAmount, item.fnCurrency), mono: true },
                                          { label: "Days Open", value: String(item.daysOpen), mono: true },
                                          { label: "Memo", value: item.memo || "—" },
                                        ],
                                      },
                                    ],
                                  })
                                }
                              >
                                <td className="mono" style={{ fontWeight: 700 }}>{item.belnr}/{item.buzei}</td>
                                <td className="mono">{item.blart}</td>
                                <td className="mono">{item.budat}</td>
                                <td className="mono">{item.party} ({item.account})</td>
                                <td>
                                  {item.status === "cleared" ? (
                                    <span className="badge badge-green mono">
                                      CLEARED (AUGBL {item.augbl}{item.augdt ? ` · ${item.augdt}` : ""})
                                    </span>
                                  ) : item.status === "residual" ? (
                                    <span className="badge badge-orange mono">
                                      OPEN RESIDUAL · REBZG {item.rebzg}
                                    </span>
                                  ) : (
                                    <span className="badge badge-blue mono">OPEN ({item.daysOpen}d)</span>
                                  )}
                                </td>
                                <td className="align-right money">{formatMoney(item.txAmount, item.txCurrency)}</td>
                                <td className="align-right money" style={{ fontWeight: 700 }}>
                                  {formatMoney(item.fnAmount, item.fnCurrency)}
                                </td>
                                <td className="align-right money">
                                  {item.grpAmount !== null ? formatMoney(item.grpAmount, item.grpCurrency) : "—"}
                                </td>
                              </tr>
                            ))
                          )}
                        </tbody>
                      </table>
                    </div>
                  )}
                </>
              )}
            </div>
          )}

          {/* HANA Subview 3: MRBR Blocked Invoices & WRX GR/IR Aging */}
          {hanaSubView === "mrbr" && (
            <>
              {!isLiveServerConnected ? (
                <>
                  <div className="card" data-testid="hana-mrbr-panel">
                    <div className="card-header">
                      <h2 className="card-title">
                        <AlertTriangle size={14} style={{ color: "var(--status-red)" }} />
                        <span>
                          MRBR Blocked MIRO Invoice {BKQ_MRBR_BLOCKED_INVOICE.belnr} — {BKQ_MRBR_BLOCKED_INVOICE.vendorName} ({BKQ_MRBR_BLOCKED_INVOICE.vendorId})
                        </span>
                      </h2>
                      <div style={{ display: "flex", gap: 6 }}>
                        <span className="badge badge-red mono">RBSTAT 5 · ZLSPR R</span>
                        <span className="badge badge-orange mono">SPGRP + SPGRM Active</span>
                      </div>
                    </div>
                    <div className="table-wrap">
                      <table className="data-table">
                        <thead>
                          <tr>
                            <th>RSEG Line</th>
                            <th>PO / Item</th>
                            <th>Material</th>
                            <th className="align-right">PO / GR / Inv Qty</th>
                            <th className="align-right">PO vs Inv Price</th>
                            <th>3-Way Match Block Reason</th>
                            <th className="align-right">Variance</th>
                          </tr>
                        </thead>
                        <tbody>
                          {BKQ_MRBR_BLOCKED_INVOICE.lines.map((line) => (
                            <tr
                              key={line.buzei}
                              onClick={() =>
                                inspect({
                                  id: `MIRO-${BKQ_MRBR_BLOCKED_INVOICE.belnr}/${line.buzei}`,
                                  kind: `MRBR · ${line.blockCode}`,
                                  area: "books",
                                  title: `${line.material} (PO ${line.poRef})`,
                                  status: { label: line.blockCode, tone: "red" },
                                  deepLink: `bomcad://${activeTenant}/books/reports/mrbr/${BKQ_MRBR_BLOCKED_INVOICE.belnr}/${line.buzei}`,
                                  sapLineage: {
                                    sourceTable: "RBKP / RSEG",
                                    sapKey: `2000 / ${BKQ_MRBR_BLOCKED_INVOICE.belnr} / ${line.buzei}`,
                                    mandt: "100",
                                    zzExtensions: {
                                      BLOCK_FLAG: line.blockCode,
                                      ZLSPR: "R",
                                      EBELN: line.poRef,
                                    },
                                  },
                                  sections: [
                                    {
                                      title: "3-Way Match Breakdown",
                                      items: [
                                        { label: "PO / GR / Inv Qty", value: `${line.poQty} / ${line.grQty} / ${line.invQty}`, mono: true },
                                        { label: "PO vs Inv Price", value: `${line.poPrice} vs ${line.invPrice}`, mono: true },
                                        { label: "Block Reason", value: line.blockLabel, tone: "red" },
                                        { label: "Variance", value: line.varianceAmount, mono: true, tone: "red" },
                                      ],
                                    },
                                  ],
                                })
                              }
                            >
                              <td className="mono">{line.buzei}</td>
                              <td className="mono" style={{ fontWeight: 700 }}>{line.poRef}</td>
                              <td className="mono">{line.material}</td>
                              <td className="align-right mono num">{line.poQty} / {line.grQty} / {line.invQty}</td>
                              <td className="align-right mono num">{line.poPrice} vs {line.invPrice}</td>
                              <td><span className="badge badge-red mono">{line.blockLabel}</span></td>
                              <td className="align-right money money-neg" style={{ fontWeight: 700 }}>{line.varianceAmount}</td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  </div>

                  <div className="card" data-testid="hana-wrx-aging">
                    <div className="card-header">
                      <h2 className="card-title">
                        <span>GL {BKQ_WRX_AGING.glAccount} ({BKQ_WRX_AGING.ktosl}) PO-Level GR/IR Clearing Aging</span>
                      </h2>
                      <div style={{ display: "flex", gap: 6 }}>
                        <span className="badge badge-teal mono">Total {BKQ_WRX_AGING.totalAmount} ({BKQ_WRX_AGING.poLineCount} PO lines)</span>
                        <span className="badge badge-green mono">ACDOCA Tie-Out Δ {BKQ_WRX_AGING.acdocaTieOutDelta}</span>
                      </div>
                    </div>
                    <div className="card-body kpi-grid">
                      {BKQ_WRX_AGING.buckets.map((b) => (
                        <div key={b.label} className="kpi-card">
                          <span className="kpi-label">{b.label} ({b.lines} lines)</span>
                          <span
                            className="kpi-value mono num"
                            style={{ color: b.label.startsWith("90+") ? "var(--status-red)" : undefined }}
                          >
                            {b.amount}
                          </span>
                          <span className="kpi-sub">{b.action}</span>
                        </div>
                      ))}
                    </div>
                  </div>
                </>
              ) : !liveMrbrAndWrx ? (
                <div className="card" data-testid="hana-mrbr-panel">
                  {renderLiveStateCardBody("HANA MRBR & WRX GR/IR", hanaGrIrQuery)}
                </div>
              ) : (
                <>
                  <div className="card" data-testid="hana-mrbr-panel">
                    <div className="card-header">
                      <h2 className="card-title">
                        <AlertTriangle size={14} style={{ color: "var(--status-red)" }} />
                        <span>MRBR Blocked Logistics Invoices — {activeHanaCompanyLabel}</span>
                      </h2>
                      <span className="badge badge-neutral mono">
                        {liveMrbrAndWrx.invoices.length} blocked invoice(s)
                      </span>
                    </div>
                    {liveMrbrAndWrx.invoices.length === 0 ? (
                      <div className="card-body" style={{ color: "var(--text-muted)" }}>
                        No blocked MIRO invoices (RBKP/RSEG) for company {effectiveHanaCompany}.
                      </div>
                    ) : (
                      <div className="table-wrap">
                        <table className="data-table">
                          <thead>
                            <tr>
                              <th>MIRO / Line</th>
                              <th>Vendor</th>
                              <th>PO / Item</th>
                              <th>Material</th>
                              <th className="align-right">GR / Inv Qty</th>
                              <th className="align-right">PO vs Inv Price</th>
                              <th>Block Flags</th>
                              <th className="align-right">Price Var</th>
                            </tr>
                          </thead>
                          <tbody>
                            {liveMrbrAndWrx.invoices.flatMap((inv) =>
                              inv.lines.map((line) => (
                                <tr
                                  key={`${inv.belnr}-${line.buzei}`}
                                  onClick={() =>
                                    inspect({
                                      id: `MIRO-${inv.belnr}/${line.buzei}`,
                                      kind: `MRBR · ${line.reasons}`,
                                      area: "books",
                                      title: `${line.matnr} (PO ${line.ebeln}/${line.ebelp})`,
                                      status: { label: line.reasons, tone: "red" },
                                      deepLink: `bomcad://${activeTenant}/books/reports/mrbr/${inv.belnr}/${line.buzei}`,
                                      hanaLineageRef: { entity: "purchase_order", id: line.ebeln },
                                      sapLineage: {
                                        sourceTable: "RBKP / RSEG",
                                        sapKey: `${inv.bukrs} / ${inv.belnr} / ${line.buzei}`,
                                        mandt: hanaMandtLabel,
                                        zzExtensions: {
                                          RBSTAT: inv.rbstat,
                                          ZLSPR: inv.zlspr,
                                          EBELN: line.ebeln,
                                        },
                                      },
                                      sections: [
                                        {
                                          title: "3-Way Match Variance",
                                          items: [
                                            { label: "Vendor", value: `${inv.vendorName} (${inv.lifnr})` },
                                            { label: "GR / Inv Qty", value: `${line.grQty} / ${line.invoicedQty}`, mono: true },
                                            { label: "Price Variance", value: line.priceVariance, mono: true, tone: "red" },
                                            { label: "Qty Variance", value: line.qtyVariance, mono: true },
                                          ],
                                        },
                                      ],
                                    })
                                  }
                                >
                                  <td className="mono" style={{ fontWeight: 700 }}>{inv.belnr}/{line.buzei}</td>
                                  <td>{inv.vendorName}</td>
                                  <td className="mono">{line.ebeln}/{line.ebelp}</td>
                                  <td className="mono">{line.matnr}</td>
                                  <td className="align-right mono num">{line.grQty} / {line.invoicedQty}</td>
                                  <td className="align-right mono num">{line.poPrice} vs {line.invPrice}</td>
                                  <td><span className="badge badge-red mono">{line.reasons}</span></td>
                                  <td className="align-right money money-neg" style={{ fontWeight: 700 }}>
                                    {line.priceVariance}
                                  </td>
                                </tr>
                              )),
                            )}
                          </tbody>
                        </table>
                      </div>
                    )}
                  </div>

                  <div className="card" data-testid="hana-wrx-aging">
                    <div className="card-header">
                      <h2 className="card-title">
                        <span>GL 2110 (WRX) PO-Level GR/IR Clearing Aging — {activeHanaCompanyLabel}</span>
                      </h2>
                      <div style={{ display: "flex", gap: 6 }}>
                        <span className="badge badge-teal mono">
                          Total {formatMoney(liveMrbrAndWrx.wrx.totalNet, liveMrbrAndWrx.wrx.currency)} ({liveMrbrAndWrx.wrx.openPoLineCount} PO lines)
                        </span>
                        <span className={`badge mono ${liveMrbrAndWrx.wrx.reconcilesToGl ? "badge-green" : "badge-red"}`}>
                          ACDOCA Tie-Out Δ {formatMoney(liveMrbrAndWrx.wrx.reconciliationDelta, liveMrbrAndWrx.wrx.currency)}
                        </span>
                      </div>
                    </div>
                    <div className="card-body kpi-grid">
                      {liveMrbrAndWrx.wrx.buckets.map((b) => (
                        <div key={b.label} className="kpi-card">
                          <span className="kpi-label">{b.label}</span>
                          <span
                            className="kpi-value mono num"
                            style={{ color: b.label.startsWith("90+") && Math.abs(b.amount) > 0 ? "var(--status-red)" : undefined }}
                          >
                            {formatMoney(b.amount, liveMrbrAndWrx.wrx.currency)}
                          </span>
                          <span className="kpi-sub">{b.action}</span>
                        </div>
                      ))}
                    </div>
                  </div>
                </>
              )}
            </>
          )}

          {/* HANA Subview 4: Controlling P&L, Dual-Book Fixed Assets & Material Ledger CKM3N */}
          {hanaSubView === "controlling" && (
            <>
              <div className="card" data-testid="hana-controlling-pnl">
                <div className="card-header">
                  <h2 className="card-title">
                    <FileBarChart2 size={14} />
                    <span>Controlling P&L (RCNTR · PRCTR · PS_POSID WBS · ZZ_PRODUCT_LINE)</span>
                  </h2>
                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                    {coSliceChips.map((chip) => (
                      <button
                        key={chip}
                        type="button"
                        className={`btn mono${coSliceFilter === chip ? " btn-primary" : ""}`}
                        style={{ fontSize: "var(--text-xs)", padding: "3px 8px" }}
                        onClick={() => setCoSliceFilter(chip)}
                      >
                        {chip === "all" ? "All Slices" : chip}
                      </button>
                    ))}
                  </div>
                </div>
                {isLiveServerConnected && !hanaControllingQuery.data ? (
                  renderLiveStateCardBody("HANA Controlling P&L", hanaControllingQuery)
                ) : (
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>Cost Center (RCNTR)</th>
                          <th>Profit Center (PRCTR)</th>
                          <th>WBS (PS_POSID)</th>
                          <th>ZZ_PRODUCT_LINE</th>
                          <th className="align-right">Revenue</th>
                          <th className="align-right">COGS</th>
                          <th className="align-right">Margin</th>
                        </tr>
                      </thead>
                      <tbody>
                        {filteredCoPnl.length === 0 ? (
                          <tr>
                            <td colSpan={7} style={{ textAlign: "center", color: "var(--text-muted)", padding: 16 }}>
                              No Controlling P&L slices returned for {activeHanaCompanyLabel}.
                            </td>
                          </tr>
                        ) : (
                          filteredCoPnl.map((row) => (
                            <tr
                              key={row.id}
                              onClick={() =>
                                inspect({
                                  id: `${row.rcntr || "CO"}:${row.prctr || "ALL"}`,
                                  kind: "CO Margin Slice (ACDOCA)",
                                  area: "books",
                                  title: `${row.zzProductLine || row.rcntr} · ${row.wbs || row.prctr}`,
                                  status: { label: `${row.marginPct} GM`, tone: "green" },
                                  deepLink: `bomcad://${activeTenant}/books/reports/co/${row.rcntr || row.prctr}`,
                                  hanaLineageRef: { entity: "journal_entry", id: row.rcntr || row.prctr },
                                  sapLineage: {
                                    sourceTable: "ACDOCA / CSKS / CEPC / PRPS",
                                    sapKey: `${row.rcntr} / ${row.prctr} / ${row.wbs}`,
                                    mandt: hanaMandtLabel,
                                    zzExtensions: {
                                      ...(row.zzProductLine ? { ZZ_PRODUCT_LINE: row.zzProductLine } : {}),
                                      ...(row.rcntr ? { RCNTR: row.rcntr } : {}),
                                      ...(row.prctr ? { PRCTR: row.prctr } : {}),
                                      ...(row.wbs ? { PS_POSID: row.wbs } : {}),
                                    },
                                  },
                                  sections: [
                                    {
                                      title: "Controlling P&L",
                                      items: [
                                        { label: "Revenue", value: row.revenue, mono: true },
                                        { label: "COGS", value: row.cogs, mono: true },
                                        { label: "Margin", value: `${row.margin} (${row.marginPct})`, mono: true, tone: "green" },
                                      ],
                                    },
                                  ],
                                })
                              }
                            >
                              <td className="mono" style={{ fontWeight: 700 }}>{row.rcntr || "—"}</td>
                              <td className="mono">{row.prctr || "—"}</td>
                              <td className="mono">{row.wbs || "—"}</td>
                              <td>
                                {row.zzProductLine ? (
                                  <span className="badge badge-teal mono">{row.zzProductLine}</span>
                                ) : (
                                  "—"
                                )}
                              </td>
                              <td className="align-right money">{row.revenue}</td>
                              <td className="align-right money">{row.cogs}</td>
                              <td className="align-right money money-pos" style={{ fontWeight: 700 }}>
                                {row.margin} ({row.marginPct})
                              </td>
                            </tr>
                          ))
                        )}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>

              {/* Dual-Book Fixed Assets (ANLA/ANLC) + Material Ledger (CKM3N) */}
              <div className="grid-2">
                {!isLiveServerConnected ? (
                  <>
                    <div
                      className="card"
                      data-testid="hana-dual-book-asset"
                      style={{ cursor: "pointer" }}
                      onClick={() =>
                        inspect({
                          id: BKQ_DUAL_BOOK_ASSET.anln1,
                          kind: "Dual-Book Fixed Asset (ANLA/ANLC)",
                          area: "books",
                          title: BKQ_DUAL_BOOK_ASSET.name,
                          status: { label: `Basis Δ ${BKQ_DUAL_BOOK_ASSET.deferredTaxDelta}`, tone: "blue" },
                          deepLink: `bomcad://${activeTenant}/books/reports/assets/${BKQ_DUAL_BOOK_ASSET.anln1}`,
                          sapLineage: {
                            sourceTable: "ANLA / ANLB / ANLC",
                            sapKey: `2000 / ${BKQ_DUAL_BOOK_ASSET.anln1} (Area 01 vs Area 30)`,
                            mandt: "100",
                            zzExtensions: {
                              AREA_01_0L_NBV: BKQ_DUAL_BOOK_ASSET.area01Nbv,
                              AREA_30_2L_NBV: BKQ_DUAL_BOOK_ASSET.area30Nbv,
                            },
                          },
                          sections: [
                            {
                              title: "Parallel Depreciation Areas",
                              items: [
                                { label: "Acquisition Cost", value: BKQ_DUAL_BOOK_ASSET.acquisitionCost, mono: true },
                                { label: BKQ_DUAL_BOOK_ASSET.area01Label, value: `NBV ${BKQ_DUAL_BOOK_ASSET.area01Nbv}`, mono: true },
                                { label: BKQ_DUAL_BOOK_ASSET.area30Label, value: `NBV ${BKQ_DUAL_BOOK_ASSET.area30Nbv}`, mono: true },
                                { label: "Deferred-Tax Basis Delta", value: BKQ_DUAL_BOOK_ASSET.deferredTaxDelta, mono: true, tone: "orange" },
                              ],
                            },
                          ],
                        })
                      }
                    >
                      <div className="card-header">
                        <h2 className="card-title">Dual-Book Fixed Asset (ANLA / ANLC)</h2>
                        <span className="badge badge-teal mono">{BKQ_DUAL_BOOK_ASSET.anln1}</span>
                      </div>
                      <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                        <div style={{ fontWeight: 700 }}>{BKQ_DUAL_BOOK_ASSET.name}</div>
                        <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          {BKQ_DUAL_BOOK_ASSET.company} · Cap Date {BKQ_DUAL_BOOK_ASSET.capDate} · Acq {BKQ_DUAL_BOOK_ASSET.acquisitionCost}
                        </div>
                        <div className="kpi-grid">
                          <div className="kpi-card">
                            <span className="kpi-label">{BKQ_DUAL_BOOK_ASSET.area01Label}</span>
                            <span className="kpi-value mono num">{BKQ_DUAL_BOOK_ASSET.area01Nbv}</span>
                            <span className="kpi-sub mono">Accum Depr {BKQ_DUAL_BOOK_ASSET.area01AccumDepr}</span>
                          </div>
                          <div className="kpi-card">
                            <span className="kpi-label">{BKQ_DUAL_BOOK_ASSET.area30Label}</span>
                            <span className="kpi-value mono num">{BKQ_DUAL_BOOK_ASSET.area30Nbv}</span>
                            <span className="kpi-sub mono">Accum Depr {BKQ_DUAL_BOOK_ASSET.area30AccumDepr}</span>
                          </div>
                        </div>
                        <div className="banner banner-info">
                          Deferred-Tax Book/Tax Basis Delta: <strong className="mono">{BKQ_DUAL_BOOK_ASSET.deferredTaxDelta}</strong>
                        </div>
                      </div>
                    </div>

                    <div
                      className="card"
                      data-testid="hana-ckm3n-card"
                      style={{ cursor: "pointer" }}
                      onClick={() =>
                        inspect({
                          id: `CKM3N-${BKQ_MATERIAL_LEDGER_CKM3N.material}`,
                          kind: "Material Ledger Actual Costing (CKMLCR)",
                          area: "books",
                          title: `${BKQ_MATERIAL_LEDGER_CKM3N.material} · Plant ${BKQ_MATERIAL_LEDGER_CKM3N.plant}`,
                          status: { label: `PUP ${BKQ_MATERIAL_LEDGER_CKM3N.pupPvprs}`, tone: "teal" },
                          deepLink: `bomcad://${activeTenant}/books/reports/ckm3n/${BKQ_MATERIAL_LEDGER_CKM3N.material}`,
                          sapLineage: {
                            sourceTable: "CKMLHD / CKMLCR / CKMLPP",
                            sapKey: `Plant ${BKQ_MATERIAL_LEDGER_CKM3N.plant} / ${BKQ_MATERIAL_LEDGER_CKM3N.material} / ${BKQ_MATERIAL_LEDGER_CKM3N.period}`,
                            mandt: "100",
                            zzExtensions: {
                              STPRS: BKQ_MATERIAL_LEDGER_CKM3N.stprs,
                              PVPRS_PUP: BKQ_MATERIAL_LEDGER_CKM3N.pupPvprs,
                            },
                          },
                          sections: [
                            {
                              title: "CKM3N Price Analysis",
                              items: [
                                { label: "Standard Price (STPRS)", value: BKQ_MATERIAL_LEDGER_CKM3N.stprs, mono: true },
                                { label: "Single-Level Variance (PRD)", value: BKQ_MATERIAL_LEDGER_CKM3N.prdVariance, mono: true },
                                { label: "Multi-Level Variance (PRY)", value: BKQ_MATERIAL_LEDGER_CKM3N.pryVariance, mono: true },
                                { label: "Actual PUP (PVPRS)", value: BKQ_MATERIAL_LEDGER_CKM3N.pupPvprs, mono: true, tone: "green" },
                              ],
                            },
                          ],
                        })
                      }
                    >
                      <div className="card-header">
                        <h2 className="card-title">Material Ledger Actual Costing (CKM3N)</h2>
                        <span className="badge badge-teal mono">{BKQ_MATERIAL_LEDGER_CKM3N.material}</span>
                      </div>
                      <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                        <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          Plant {BKQ_MATERIAL_LEDGER_CKM3N.plant} · Period {BKQ_MATERIAL_LEDGER_CKM3N.period}
                        </div>
                        <div className="kpi-grid">
                          <div className="kpi-card">
                            <span className="kpi-label">Standard Price (STPRS)</span>
                            <span className="kpi-value mono num">{BKQ_MATERIAL_LEDGER_CKM3N.stprs}</span>
                            <span className="kpi-sub mono">PRD {BKQ_MATERIAL_LEDGER_CKM3N.prdVariance} · PRY {BKQ_MATERIAL_LEDGER_CKM3N.pryVariance}</span>
                          </div>
                          <div className="kpi-card">
                            <span className="kpi-label">Actual PUP (PVPRS)</span>
                            <span className="kpi-value mono num" style={{ color: "var(--accent)" }}>
                              PUP {BKQ_MATERIAL_LEDGER_CKM3N.pupPvprs}
                            </span>
                            <span className="kpi-sub mono">Total Price Diff {BKQ_MATERIAL_LEDGER_CKM3N.totalPriceDiff}</span>
                          </div>
                        </div>
                        <div className="banner banner-ok">{BKQ_MATERIAL_LEDGER_CKM3N.glTieOut}</div>
                      </div>
                    </div>
                  </>
                ) : (
                  <>
                    {/* 100% LIVE Dual-Book Fixed Assets */}
                    <div className="card" data-testid="hana-dual-book-asset">
                      <div className="card-header">
                        <h2 className="card-title">Dual-Book Fixed Assets (ANLA / ANLC)</h2>
                        <span className="badge badge-teal mono">
                          {liveDualBookAssets ? `${liveDualBookAssets.assets.length} asset(s)` : "—"}
                        </span>
                      </div>
                      {!liveDualBookAssets || liveDualBookAssets.assets.length === 0 ? (
                        <div className="card-body" style={{ color: "var(--text-muted)" }}>
                          No ANLA/ANLC fixed assets recorded for {activeHanaCompanyLabel}.
                        </div>
                      ) : (
                        <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                          {liveDualBookAssets.assets.map((asset) => (
                            <div
                              key={asset.anln1}
                              style={{
                                padding: 10,
                                borderRadius: "var(--radius-sm)",
                                border: "1px solid var(--border-hairline)",
                                cursor: "pointer",
                              }}
                              onClick={() =>
                                inspect({
                                  id: asset.anln1,
                                  kind: "Dual-Book Fixed Asset (ANLA/ANLC)",
                                  area: "books",
                                  title: asset.description,
                                  status: { label: `Basis Δ ${asset.basisDelta}`, tone: "blue" },
                                  deepLink: `bomcad://${activeTenant}/books/reports/assets/${asset.anln1}`,
                                  hanaLineageRef: { entity: "fixed_asset", id: asset.anln1 },
                                  sapLineage: {
                                    sourceTable: "ANLA / ANLC",
                                    sapKey: `${asset.bukrs} / ${asset.anln1}`,
                                    mandt: hanaMandtLabel,
                                  },
                                  sections: [
                                    {
                                      title: "Parallel Depreciation Areas",
                                      items: [
                                        { label: "Acquisition Cost", value: asset.acquisitionCost, mono: true },
                                        { label: `Area ${asset.bookArea} (${asset.bookLedger}) NBV`, value: asset.bookNbv, mono: true },
                                        { label: `Area ${asset.taxArea} (${asset.taxLedger}) NBV`, value: asset.taxNbv, mono: true },
                                        { label: "Basis Delta", value: asset.basisDelta, mono: true, tone: "orange" },
                                      ],
                                    },
                                  ],
                                })
                              }
                            >
                              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                                <strong>{asset.description}</strong>
                                <span className="badge badge-teal mono">{asset.anln1}</span>
                              </div>
                              <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)", margin: "4px 0 8px" }}>
                                {asset.bukrs} · Cap {asset.capDate} · Acq {asset.acquisitionCost}
                              </div>
                              <div className="kpi-grid">
                                <div className="kpi-card">
                                  <span className="kpi-label">Area {asset.bookArea} ({asset.bookLedger})</span>
                                  <span className="kpi-value mono num">{asset.bookNbv}</span>
                                  <span className="kpi-sub mono">Accum {asset.bookAccumDepr}</span>
                                </div>
                                <div className="kpi-card">
                                  <span className="kpi-label">Area {asset.taxArea} ({asset.taxLedger})</span>
                                  <span className="kpi-value mono num">{asset.taxNbv}</span>
                                  <span className="kpi-sub mono">Accum {asset.taxAccumDepr}</span>
                                </div>
                              </div>
                              <div className="banner banner-info" style={{ marginTop: 8 }}>
                                Book/Tax Basis Delta: <strong className="mono">{asset.basisDelta}</strong>
                                {asset.dtl ? ` · DTL ${asset.dtl}` : ""}
                              </div>
                            </div>
                          ))}
                        </div>
                      )}
                    </div>

                    {/* 100% LIVE Material Ledger CKM3N */}
                    <div className="card" data-testid="hana-ckm3n-card">
                      <div className="card-header">
                        <h2 className="card-title">Material Ledger Actual Costing (CKM3N)</h2>
                        <span className="badge badge-teal mono">
                          {liveMaterialLedger ? `Plant ${liveMaterialLedger.plant}` : "—"}
                        </span>
                      </div>
                      {!liveMaterialLedger || liveMaterialLedger.materials.length === 0 ? (
                        <div className="card-body" style={{ color: "var(--text-muted)" }}>
                          No CKMLHD/CKMLCR actual costing rows for {activeHanaCompanyLabel}.
                        </div>
                      ) : (
                        <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                          {liveMaterialLedger.materials.map((m) => (
                            <div
                              key={`${m.matnr}-${m.curtp}`}
                              style={{
                                padding: 10,
                                borderRadius: "var(--radius-sm)",
                                border: "1px solid var(--border-hairline)",
                                cursor: "pointer",
                              }}
                              onClick={() =>
                                inspect({
                                  id: `CKM3N-${m.matnr}`,
                                  kind: "Material Ledger Actual Costing (CKMLCR)",
                                  area: "books",
                                  title: `${m.matnr} · Plant ${m.bwkey}`,
                                  status: { label: `PUP ${m.pup}`, tone: "teal" },
                                  deepLink: `bomcad://${activeTenant}/books/reports/ckm3n/${m.matnr}`,
                                  hanaLineageRef: { entity: "item", id: m.matnr },
                                  sapLineage: {
                                    sourceTable: "CKMLHD / CKMLCR",
                                    sapKey: `${m.bwkey} / ${m.matnr} / ${m.period} / CURTP ${m.curtp}`,
                                    mandt: hanaMandtLabel,
                                  },
                                  sections: [
                                    {
                                      title: "CKM3N Price Analysis",
                                      items: [
                                        { label: "CURTP", value: m.curtp, mono: true },
                                        { label: "Standard Price (STPRS)", value: m.stprs, mono: true },
                                        { label: "Single-Level (PRD)", value: m.prd, mono: true },
                                        { label: "Multi-Level (PRY)", value: m.pry, mono: true },
                                        { label: "Actual PUP (PVPRS)", value: m.pup, mono: true, tone: "green" },
                                      ],
                                    },
                                  ],
                                })
                              }
                            >
                              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                                <strong className="mono">{m.matnr}</strong>
                                <div style={{ display: "flex", gap: 4 }}>
                                  <span className="badge badge-blue mono">CURTP {m.curtp}</span>
                                  <span className="badge badge-neutral mono">{m.period}</span>
                                </div>
                              </div>
                              <div className="kpi-grid" style={{ marginTop: 8 }}>
                                <div className="kpi-card">
                                  <span className="kpi-label">Standard (STPRS)</span>
                                  <span className="kpi-value mono num">{m.stprs}</span>
                                  <span className="kpi-sub mono">PRD {m.prd} · PRY {m.pry}</span>
                                </div>
                                <div className="kpi-card">
                                  <span className="kpi-label">Actual PUP (PVPRS)</span>
                                  <span className="kpi-value mono num" style={{ color: "var(--accent)" }}>
                                    PUP {m.pup}
                                  </span>
                                  <span className="kpi-sub mono">Ending Actual {m.endingActual}</span>
                                </div>
                              </div>
                            </div>
                          ))}
                          <div className={`banner ${liveMaterialLedger.tiesToInventory ? "banner-ok" : "banner-warn"}`}>
                            {liveMaterialLedger.tiesToInventory
                              ? "CKM3N Periodic Unit Price ties cleanly to ending inventory valuation."
                              : "CKM3N ending inventory tie-out variance detected."}
                          </div>
                        </div>
                      )}
                    </div>
                  </>
                )}
              </div>
            </>
          )}

          {/* HANA Subview 5: Treasury & Fiscal (GET /hana/finance/treasury) */}
          {hanaSubView === "treasury" && (
            <div data-testid="hana-treasury-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
              {!isLiveServerConnected ? (
                <div className="card">
                  <div className="card-header">
                    <h2 className="card-title">
                      <Landmark size={14} />
                      <span>SAP Treasury & Fiscal Controls (FEBKO / REGUH / FQM_FLOW / T007A / OB52 / T009)</span>
                    </h2>
                  </div>
                  <div className="card-body">
                    <div className="banner banner-info">
                      Connect to a live Bomcad server with an imported SAP HANA snapshot to inspect live bank statements (FEBKO/FEBEP), payment runs (REGUH), liquidity forecast (FQM_FLOW), VAT codes (T007A), OB52 posting period locks (T001B), and Fiscal Year Variant rules (T009/T009B).
                    </div>
                  </div>
                </div>
              ) : !hanaTreasuryQuery.data ? (
                <div className="card">
                  {renderLiveStateCardBody("HANA Treasury & Fiscal", hanaTreasuryQuery)}
                </div>
              ) : (
                <>
                  <div className="grid-2">
                    <div className="card">
                      <div className="card-header">
                        <h2 className="card-title">Electronic Bank Statements (FEBKO / FEBEP)</h2>
                        <span className="badge badge-teal mono">
                          {hanaTreasuryQuery.data.bank_statements?.length ?? 0} rows
                        </span>
                      </div>
                      {renderDynamicRecordTable(
                        hanaTreasuryQuery.data.bank_statements ?? [],
                        "No FEBKO/FEBEP electronic bank statements in snapshot.",
                      )}
                    </div>

                    <div className="card">
                      <div className="card-header">
                        <h2 className="card-title">Payment Runs (REGUH)</h2>
                        <span className="badge badge-teal mono">
                          {hanaTreasuryQuery.data.payment_runs?.length ?? 0} rows
                        </span>
                      </div>
                      {renderDynamicRecordTable(
                        hanaTreasuryQuery.data.payment_runs ?? [],
                        "No REGUH payment runs in snapshot.",
                      )}
                    </div>
                  </div>

                  <div className="grid-2">
                    <div className="card">
                      <div className="card-header">
                        <h2 className="card-title">Cash Liquidity Forecast (FQM_FLOW)</h2>
                        <span className="badge badge-teal mono">
                          {hanaTreasuryQuery.data.cash_flows?.length ?? 0} rows
                        </span>
                      </div>
                      {renderDynamicRecordTable(
                        hanaTreasuryQuery.data.cash_flows ?? [],
                        "No FQM_FLOW liquidity forecast records in snapshot.",
                      )}
                    </div>

                    <div className="card">
                      <div className="card-header">
                        <h2 className="card-title">VAT / Tax Codes (T007A)</h2>
                        <span className="badge badge-teal mono">
                          {hanaTreasuryQuery.data.vat_codes?.length ?? 0} codes
                        </span>
                      </div>
                      {renderDynamicRecordTable(
                        hanaTreasuryQuery.data.vat_codes ?? [],
                        "No T007A tax codes in snapshot.",
                      )}
                    </div>
                  </div>

                  <div className="grid-2">
                    <div className="card">
                      <div className="card-header">
                        <h2 className="card-title">OB52 Posting Period Locks (T001B)</h2>
                        <span className="badge badge-teal mono">
                          {hanaTreasuryQuery.data.ob52_periods?.length ?? 0} rules
                        </span>
                      </div>
                      {renderDynamicRecordTable(
                        hanaTreasuryQuery.data.ob52_periods ?? [],
                        "No T001B OB52 posting period rules in snapshot.",
                      )}
                    </div>

                    <div className="card">
                      <div className="card-header">
                        <h2 className="card-title">Fiscal Year Variant Rules (T009 / T009B · FYV V3 / K4)</h2>
                        <span className="badge badge-teal mono">
                          {hanaTreasuryQuery.data.fyv_rules?.length ?? 0} rules
                        </span>
                      </div>
                      {renderDynamicRecordTable(
                        hanaTreasuryQuery.data.fyv_rules ?? [],
                        "No T009/T009B fiscal year variant rules in snapshot.",
                      )}
                    </div>
                  </div>
                </>
              )}
            </div>
          )}

          {/* HANA Subview 6: Sensitive Master-Data Change Audit (GET /hana/finance/change-audit) */}
          {hanaSubView === "change-audit" && (
            <div className="card" data-testid="hana-change-audit-panel">
              <div className="card-header">
                <h2 className="card-title">
                  <ShieldCheck size={14} />
                  <span>Sensitive Master-Data Change Audit (CDHDR / CDPOS)</span>
                </h2>
                <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                  <select
                    className="select mono"
                    style={{ width: 140 }}
                    aria-label="Filter change audit by SAP table"
                    value={auditTableFilter}
                    onChange={(e) => setAuditTableFilter(e.target.value)}
                  >
                    <option value="">All Tables</option>
                    <option value="LFBK">LFBK (Vendor Bank)</option>
                    <option value="BUT0BK">BUT0BK (BP Bank)</option>
                    <option value="LFA1">LFA1 (Vendor Master)</option>
                    <option value="KNB1">KNB1 (Customer FI)</option>
                    <option value="MARA">MARA (Material)</option>
                    <option value="SKA1">SKA1 (COA)</option>
                  </select>
                  <span className="badge badge-green">PII Mask Enforced</span>
                </div>
              </div>
              {!isLiveServerConnected ? (
                <div className="card-body">
                  <div className="banner banner-info">
                    Connect to a live Bomcad server with an imported SAP HANA snapshot to inspect live CDHDR/CDPOS sensitive change documents (bank IBAN updates, payment blocks, credit limits) with automatic PII masking verification.
                  </div>
                </div>
              ) : !hanaChangeAuditQuery.data ? (
                renderLiveStateCardBody("HANA Change Audit (CDHDR/CDPOS)", hanaChangeAuditQuery)
              ) : (
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Change #</th>
                        <th>Date</th>
                        <th>User</th>
                        <th>Object</th>
                        <th>Table.Field</th>
                        <th>Old Value</th>
                        <th>New Value</th>
                        <th>PII Protection</th>
                      </tr>
                    </thead>
                    <tbody>
                      {(hanaChangeAuditQuery.data.changes ?? []).length === 0 ? (
                        <tr>
                          <td colSpan={8} style={{ textAlign: "center", color: "var(--text-muted)", padding: 16 }}>
                            No CDHDR/CDPOS sensitive master-data changes found for this filter.
                          </td>
                        </tr>
                      ) : (
                        hanaChangeAuditQuery.data.changes.map((chg, idx) => (
                          <tr
                            key={`${chg.changenr}-${chg.tabname}-${chg.fname}-${idx}`}
                            onClick={() =>
                              inspect({
                                id: chg.changenr,
                                kind: `CDPOS · ${chg.objectclas}`,
                                area: "books",
                                title: `${chg.tabname}.${chg.fname} (${chg.objectid})`,
                                status: {
                                  label: chg.pii_masked ? "PII Masked" : "Audit Recorded",
                                  tone: chg.pii_masked ? "green" : "teal",
                                },
                                deepLink: `bomcad://${activeTenant}/books/reports/change-audit/${chg.changenr}`,
                                hanaLineageRef: { entity: "table", id: chg.tabname },
                                sapLineage: {
                                  sourceTable: "CDHDR / CDPOS",
                                  sapKey: `${chg.objectclas} / ${chg.objectid} / ${chg.changenr}`,
                                  mandt: hanaMandtLabel,
                                },
                                sections: [
                                  {
                                    title: "Field Change Detail",
                                    items: [
                                      { label: "Table.Field", value: `${chg.tabname}.${chg.fname}`, mono: true },
                                      { label: "Old Value", value: chg.value_old || "—", mono: true },
                                      { label: "New Value", value: chg.value_new || "—", mono: true },
                                      { label: "Changed By / Date", value: `${chg.username} · ${chg.udate}`, mono: true },
                                    ],
                                  },
                                ],
                              })
                            }
                          >
                            <td className="mono" style={{ fontWeight: 700 }}>{chg.changenr}</td>
                            <td className="mono">{chg.udate}</td>
                            <td className="mono">{chg.username}</td>
                            <td className="mono">{chg.objectclas} / {chg.objectid}</td>
                            <td className="mono" style={{ fontWeight: 650 }}>{chg.tabname}.{chg.fname}</td>
                            <td className="mono" style={{ color: "var(--text-secondary)" }}>{chg.value_old || "—"}</td>
                            <td className="mono" style={{ fontWeight: 650 }}>{chg.value_new || "—"}</td>
                            <td>
                              {chg.pii_masked ? (
                                <span className="badge badge-green">PII MASKED</span>
                              ) : (
                                <span className="badge badge-neutral">Non-PII</span>
                              )}
                            </td>
                          </tr>
                        ))
                      )}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          )}
        </div>
      )}

      {/* Drawer 1: Post Manual Journal Entry */}
      <DrawerModal
        open={manualJeOpen}
        onClose={() => setManualJeOpen(false)}
        title="Post Manual Journal Entry"
        subtitle="Double-entry balanced General Journal posting with optional dimension tags & Period 13 year-end adjustment."
        variant="drawer"
        width="lg"
        testId="manual-je-drawer"
        footer={
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", width: "100%" }}>
            <span className={`badge mono ${jeTotals.balanced ? "badge-green" : "badge-orange"}`}>
              Dr {formatMoney(jeTotals.dr)} · Cr {formatMoney(jeTotals.cr)}
              {jeTotals.balanced ? " · Balanced" : ` · Out by ${formatMoney(jeTotals.diff)}`}
            </span>
            <div style={{ display: "flex", gap: 8 }}>
              <button type="button" className="btn" onClick={() => setManualJeOpen(false)}>
                Cancel
              </button>
              <button
                type="button"
                className="btn btn-primary"
                disabled={!jeTotals.balanced || submittingJe}
                onClick={() => void handlePostManualJe()}
                data-testid="submit-manual-je-btn"
              >
                <FilePlus2 size={13} />
                <span>{submittingJe ? "Posting…" : "Post Journal Entry"}</span>
              </button>
            </div>
          </div>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="je-date">Posting Date</label>
              <input
                id="je-date"
                type="date"
                className="input mono"
                value={jeDate}
                onChange={(e) => setJeDate(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="je-ref">Reference</label>
              <input
                id="je-ref"
                type="text"
                className="input mono"
                placeholder="e.g. AJE-2026-01"
                value={jeReference}
                onChange={(e) => setJeReference(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="je-memo">Header Memo</label>
              <input
                id="je-memo"
                type="text"
                className="input"
                placeholder="e.g. Monthly depreciation / accrual adjustment"
                value={jeMemo}
                onChange={(e) => setJeMemo(e.target.value)}
              />
            </div>
          </div>

          <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)" }}>
            <input
              type="checkbox"
              checked={jePeriod13}
              onChange={(e) => setJePeriod13(e.target.checked)}
            />
            <span>Year-End Adjustment Period 13 (YYYY-13 for December close)</span>
          </label>

          <datalist id="bomcad-gl-accounts">
            {(accountsQuery.data?.accounts ?? []).map((acct, idx) => (
              <option key={idx} value={String(acct.code ?? "")}>
                {String(acct.name ?? "")}
              </option>
            ))}
          </datalist>

          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th style={{ width: 96 }}>GL Code</th>
                  <th style={{ width: 105 }}>Debit</th>
                  <th style={{ width: 105 }}>Credit</th>
                  <th>Line Memo</th>
                  <th style={{ width: 105 }}>Cost Center</th>
                  <th style={{ width: 135 }}>Enterprise / Field</th>
                  <th style={{ width: 34 }} />
                </tr>
              </thead>
              <tbody>
                {jeLines.map((line, idx) => (
                  <tr key={line.id}>
                    <td>
                      <input
                        type="text"
                        list="bomcad-gl-accounts"
                        className="input mono"
                        aria-label={`Line ${idx + 1} GL Account`}
                        value={line.account}
                        onChange={(e) =>
                          setJeLines((prev) =>
                            prev.map((l) => (l.id === line.id ? { ...l, account: e.target.value } : l)),
                          )
                        }
                      />
                    </td>
                    <td>
                      <input
                        type="number"
                        step="0.01"
                        min="0"
                        className="input mono"
                        aria-label={`Line ${idx + 1} Debit`}
                        placeholder="0.00"
                        value={line.debit}
                        onChange={(e) =>
                          setJeLines((prev) =>
                            prev.map((l) =>
                              l.id === line.id
                                ? { ...l, debit: e.target.value, credit: e.target.value ? "" : l.credit }
                                : l,
                            ),
                          )
                        }
                      />
                    </td>
                    <td>
                      <input
                        type="number"
                        step="0.01"
                        min="0"
                        className="input mono"
                        aria-label={`Line ${idx + 1} Credit`}
                        placeholder="0.00"
                        value={line.credit}
                        onChange={(e) =>
                          setJeLines((prev) =>
                            prev.map((l) =>
                              l.id === line.id
                                ? { ...l, credit: e.target.value, debit: e.target.value ? "" : l.debit }
                                : l,
                            ),
                          )
                        }
                      />
                    </td>
                    <td>
                      <input
                        type="text"
                        className="input"
                        placeholder="Memo"
                        value={line.memo}
                        onChange={(e) =>
                          setJeLines((prev) =>
                            prev.map((l) => (l.id === line.id ? { ...l, memo: e.target.value } : l)),
                          )
                        }
                      />
                    </td>
                    <td>
                      <input
                        type="text"
                        className="input mono"
                        placeholder="CC-01"
                        value={line.costCenter}
                        onChange={(e) =>
                          setJeLines((prev) =>
                            prev.map((l) => (l.id === line.id ? { ...l, costCenter: e.target.value } : l)),
                          )
                        }
                      />
                    </td>
                    <td>
                      <input
                        type="text"
                        className="input mono"
                        aria-label={`Line ${idx + 1} Enterprise / Field`}
                        placeholder="e.g. corn-2026"
                        value={line.dimVal}
                        onChange={(e) =>
                          setJeLines((prev) =>
                            prev.map((l) => (l.id === line.id ? { ...l, dimVal: e.target.value } : l)),
                          )
                        }
                      />
                    </td>
                    <td>
                      <button
                        type="button"
                        className="btn btn-ghost btn-icon"
                        disabled={jeLines.length <= 2}
                        aria-label="Remove line"
                        onClick={() => setJeLines((prev) => prev.filter((l) => l.id !== line.id))}
                      >
                        <Trash2 size={13} />
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>

          <button
            type="button"
            className="btn"
            style={{ width: "fit-content" }}
            onClick={() =>
              setJeLines((prev) => [
                ...prev,
                {
                  id: `l-${Date.now()}-${prev.length}`,
                  account: "",
                  debit: "",
                  credit: "",
                  memo: "",
                  costCenter: "",
                  dimKey: "enterprise",
                  dimVal: "",
                },
              ])
            }
          >
            <Plus size={13} />
            <span>Add Journal Line</span>
          </button>
        </div>
      </DrawerModal>

      {/* Drawer 2: Reverse Journal Entry */}
      <DrawerModal
        open={reverseJeOpen}
        onClose={() => setReverseJeOpen(false)}
        title="Reverse Journal Entry"
        subtitle="Posts an immutable append-only balanced reversal entry referencing the original journal ID."
        variant="modal"
        width="sm"
        testId="reverse-je-drawer"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setReverseJeOpen(false)}>
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={!reverseEntryId.trim() || !reverseReason.trim() || submittingReverse}
              onClick={() => void handleReverseJe()}
              data-testid="submit-reverse-je-btn"
            >
              <RotateCcw size={13} />
              <span>{submittingReverse ? "Reversing…" : "Post Reversal Entry"}</span>
            </button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div className="field">
            <label htmlFor="rev-entry-id">Original Journal Entry ID</label>
            <input
              id="rev-entry-id"
              type="text"
              className="input mono"
              placeholder="e.g. JE-000014"
              value={reverseEntryId}
              onChange={(e) => setReverseEntryId(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="rev-date">Reversal Date</label>
            <input
              id="rev-date"
              type="date"
              className="input mono"
              value={reverseDate}
              onChange={(e) => setReverseDate(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="rev-reason">Audit Reversal Reason (required)</label>
            <textarea
              id="rev-reason"
              className="textarea"
              rows={3}
              placeholder="e.g. Duplicate accrual entry posted in error"
              value={reverseReason}
              onChange={(e) => setReverseReason(e.target.value)}
            />
          </div>
        </div>
      </DrawerModal>

      {/* Drawer 3: Close / Reopen Fiscal Period */}
      <DrawerModal
        open={periodCloseOpen}
        onClose={() => setPeriodCloseOpen(false)}
        title="Close / Reopen Fiscal Period"
        subtitle="Locks posting periods with a verified Trial Balance checkpoint or records an audited reopen event."
        variant="modal"
        width="md"
        testId="period-close-drawer"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setPeriodCloseOpen(false)}>
              Close Dialog
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={
                submittingPeriod ||
                !/^\d{4}-\d{2}$/.test(periodYm.trim()) ||
                (periodAction === "reopen" && !reopenReason.trim())
              }
              onClick={() => void handleSubmitPeriodAction()}
              data-testid="submit-period-close-btn"
            >
              <Lock size={13} />
              <span>
                {submittingPeriod
                  ? "Submitting…"
                  : periodAction === "close"
                    ? `Close Period ${periodYm}`
                    : `Reopen Period ${periodYm}`}
              </span>
            </button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div className="segmented" role="group" aria-label="Period action mode">
            <button
              type="button"
              className={periodAction === "close" ? "active" : ""}
              onClick={() => setPeriodAction("close")}
            >
              Close Fiscal Period
            </button>
            <button
              type="button"
              className={periodAction === "reopen" ? "active" : ""}
              onClick={() => setPeriodAction("reopen")}
            >
              Reopen Fiscal Period
            </button>
          </div>

          <div className="field">
            <label htmlFor="period-ym">Fiscal Period (YYYY-MM)</label>
            <input
              id="period-ym"
              type="text"
              className="input mono"
              placeholder="2026-05"
              value={periodYm}
              onChange={(e) => setPeriodYm(e.target.value)}
            />
          </div>

          {periodAction === "close" ? (
            <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)" }}>
              <input
                type="checkbox"
                checked={requireBankRecon}
                onChange={(e) => setRequireBankRecon(e.target.checked)}
              />
              <span>Require all imported bank & credit-card statements reconciled to $0.00 before closing</span>
            </label>
          ) : (
            <div className="field">
              <label htmlFor="reopen-reason">Audit Reopen Justification (required)</label>
              <textarea
                id="reopen-reason"
                className="textarea"
                rows={3}
                placeholder="e.g. Post CPA depreciation adjustment per Form 4562 schedule"
                value={reopenReason}
                onChange={(e) => setReopenReason(e.target.value)}
              />
            </div>
          )}

          {periodResult && (
            <div className="banner banner-ok" style={{ flexDirection: "column", gap: 4 }}>
              <strong>Period Action Complete:</strong>
              <span className="mono" style={{ fontSize: "var(--text-xs)" }}>
                Period {String(periodResult.period ?? periodYm)} · Status: {String(periodResult.status ?? "updated")}
              </span>
            </div>
          )}
        </div>
      </DrawerModal>

      {/* Drawer 4: Multi-Entity Group Consolidation */}
      <DrawerModal
        open={consolidationOpen}
        onClose={() => setConsolidationOpen(false)}
        title="Multi-Entity Group Consolidation"
        subtitle="Combines authorized entity vaults read-only with FX translation and automatic intercompany AR/AP (1250/2300) elimination."
        variant="drawer"
        width="lg"
        testId="consolidation-drawer"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setConsolidationOpen(false)}>
              Close
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={consolSlugs.length === 0 || submittingConsol}
              onClick={() => void handleRunConsolidation()}
              data-testid="submit-consolidation-btn"
            >
              <Building2 size={13} />
              <span>{submittingConsol ? "Consolidating…" : "Run Group Consolidation"}</span>
            </button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          <div className="field">
            <label>Select Entity Vaults to Consolidate</label>
            <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              {tenants.map((t) => (
                <label
                  key={t.slug}
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    padding: "6px 10px",
                    borderRadius: "var(--radius-sm)",
                    border: "1px solid var(--border-hairline)",
                    cursor: "pointer",
                  }}
                >
                  <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                    <input
                      type="checkbox"
                      checked={consolSlugs.includes(t.slug)}
                      onChange={() => toggleConsolSlug(t.slug)}
                    />
                    <strong>{t.legal_name ?? t.slug}</strong>
                  </span>
                  <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    {t.slug}
                  </span>
                </label>
              ))}
            </div>
          </div>

          <div className="form-grid">
            <div className="field">
              <label htmlFor="consol-asof">As-Of Date</label>
              <input
                id="consol-asof"
                type="date"
                className="input mono"
                value={consolAsOf}
                onChange={(e) => setConsolAsOf(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="consol-ccy">Reporting Currency</label>
              <select
                id="consol-ccy"
                className="select mono"
                value={consolCurrency}
                onChange={(e) => setConsolCurrency(e.target.value)}
              >
                {["USD", "EUR", "GBP", "CAD", "JPY", "NOK", "CHF"].map((c) => (
                  <option key={c} value={c}>{c}</option>
                ))}
              </select>
            </div>
            <div className="field">
              <label htmlFor="consol-fx-from">FX From (optional)</label>
              <input
                id="consol-fx-from"
                type="text"
                className="input mono"
                placeholder="e.g. EUR"
                value={consolFxFrom}
                onChange={(e) => setConsolFxFrom(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="consol-fx-rate">FX Rate to {consolCurrency}</label>
              <input
                id="consol-fx-rate"
                type="text"
                className="input mono"
                placeholder="e.g. 1.0850"
                value={consolFxRate}
                onChange={(e) => setConsolFxRate(e.target.value)}
              />
            </div>
          </div>

          {consolResult && (() => {
            const cbs = (consolResult.combined_balance_sheet ?? consolResult) as Record<string, unknown>;
            const repCcy = safeCurrency(cbs.reporting_currency, consolCurrency);
            const assetsMap = (cbs.assets ?? {}) as Record<string, string>;
            const liabsMap = (cbs.liabilities ?? {}) as Record<string, string>;
            const eqMap = (cbs.equity_accounts ?? {}) as Record<string, string>;
            return (
              <div style={{ display: "flex", flexDirection: "column", gap: 10 }} data-testid="consolidation-result">
                <div className="kpi-grid">
                  <div className="kpi-card">
                    <span className="kpi-label">Combined Assets</span>
                    <span className="kpi-value mono num">{formatMoney(cbs.total_assets as string, repCcy)}</span>
                  </div>
                  <div className="kpi-card">
                    <span className="kpi-label">Combined Liabilities</span>
                    <span className="kpi-value mono num">{formatMoney(cbs.total_liabilities as string, repCcy)}</span>
                  </div>
                  <div className="kpi-card">
                    <span className="kpi-label">Combined Equity</span>
                    <span className="kpi-value mono num">{formatMoney(cbs.total_equity as string, repCcy)}</span>
                  </div>
                  <div className="kpi-card">
                    <span className="kpi-label">IC AR/AP Eliminated</span>
                    <span className="kpi-value mono num" style={{ color: "var(--accent)" }}>
                      {formatMoney(cbs.intercompany_arap_eliminated as string, repCcy)}
                    </span>
                  </div>
                </div>
                <div className={`banner ${cbs.is_balanced !== false ? "banner-ok" : "banner-error"}`}>
                  {cbs.is_balanced !== false
                    ? `Consolidated Balance Sheet Balanced (Δ = ${formatMoney(cbs.balance_difference as string, repCcy)})`
                    : `Out of balance by ${formatMoney(cbs.balance_difference as string, repCcy)}`}
                </div>
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Section</th>
                        <th>GL Code</th>
                        <th className="align-right">Combined Balance ({repCcy})</th>
                      </tr>
                    </thead>
                    <tbody>
                      {Object.entries(assetsMap).map(([code, amt]) => (
                        <tr key={`a-${code}`}>
                          <td>Asset</td>
                          <td className="mono">{code}</td>
                          <td className="align-right money">{formatMoney(amt, repCcy)}</td>
                        </tr>
                      ))}
                      {Object.entries(liabsMap).map(([code, amt]) => (
                        <tr key={`l-${code}`}>
                          <td>Liability</td>
                          <td className="mono">{code}</td>
                          <td className="align-right money">{formatMoney(amt, repCcy)}</td>
                        </tr>
                      ))}
                      {Object.entries(eqMap).map(([code, amt]) => (
                        <tr key={`e-${code}`}>
                          <td>Equity</td>
                          <td className="mono">{code}</td>
                          <td className="align-right money">{formatMoney(amt, repCcy)}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            );
          })()}
        </div>
      </DrawerModal>

      <CompanyTaxInfoModal
        open={taxInfoOpen}
        onClose={() => setTaxInfoOpen(false)}
        isFarm={isAgFarm}
      />

      <DrawerModal
        open={Boolean(pendingRestoreFile)}
        onClose={() => {
          if (!restoringBackup) setPendingRestoreFile(null);
        }}
        title="Confirm Restore Workspace Backup"
        subtitle="Replaces the active workspace database and attachments with the selected backup archive."
        width="md"
        testId="restore-backup-confirm-modal"
        footer={
          <>
            <button
              type="button"
              className="btn"
              disabled={restoringBackup}
              onClick={() => setPendingRestoreFile(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={restoringBackup}
              onClick={() => void handleConfirmRestoreBackup()}
              data-testid="confirm-restore-backup-btn"
            >
              <Upload size={13} />
              <span>{restoringBackup ? "Restoring Backup…" : "Confirm Restore Backup"}</span>
            </button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div className="banner banner-warn">
            <AlertTriangle size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
            <div>
              <strong>This replaces your current books with the selected archive.</strong> A pre-restore
              safety snapshot of your current workspace will be saved automatically before any data changes.
            </div>
          </div>
          {pendingRestoreFile && (
            <div className="inspector-kv">
              <span className="inspector-k">Workspace</span>
              <span className="inspector-v mono">{activeTenant}</span>
              <span className="inspector-k">Backup File</span>
              <span className="inspector-v mono">{pendingRestoreFile.name}</span>
              <span className="inspector-k">Archive Size</span>
              <span className="inspector-v mono">
                {pendingRestoreFile.size < 1024
                  ? `${pendingRestoreFile.size} B`
                  : `${(pendingRestoreFile.size / 1024).toFixed(1)} KB`}
              </span>
            </div>
          )}
        </div>
      </DrawerModal>
    </>
  );
}
