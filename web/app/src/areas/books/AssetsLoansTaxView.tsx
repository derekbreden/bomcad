import React, { Fragment, useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  Calculator,
  ChevronDown,
  ChevronRight,
  FileSpreadsheet,
  Fuel,
  Landmark,
  LogIn,
  Play,
  Plus,
  RefreshCw,
  Scale,
  Users,
} from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { RowActionMenu } from "../../components/RowActionMenu";
import {
  DEMO_FIXED_ASSETS,
  DEMO_LOANS,
  type DemoFixedAsset,
  type DemoLoan,
} from "../../data/demoWorkspace";
import { formatFuelKind, formatMacrsClass } from "../../lib/enumLabels";
import { formatMoney, normalizeZero, parseDecimal, todayIsoDate } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { getProfileConfig, normalizeBusinessProfile } from "../../lib/profiles";
import {
  LOCAL_JURISDICTION_PRESETS,
  US_STATES_TAX_TABLE,
  getUsStateInfo,
  type UsStateTaxInfo,
} from "../../lib/states";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { AgCccLoanRecord, PayrollRegisterImportV2Request } from "../../types/domain";
import {
  DisposeAssetModal,
  LoanActivityModal,
  RecordFuelPurchaseModal,
  RegisterFixedAssetModal,
  RegisterLoanModal,
  RunDepreciationModal,
} from "./components/AssetLoanFuelModals";
import { defaultTaxYear, TaxYearSelect } from "./components/CompanyTaxInfoModal";

interface AssetDisposalSummary {
  disposal_id: string;
  disposal_date: string;
  culled_head_count?: number;
  sale_proceeds: string;
  total_gain_loss: string;
  is_long_term_1231?: boolean;
}

interface RichFixedAsset extends DemoFixedAsset {
  headCount?: number | null;
  remainingHeadCount?: number | null;
  livestockClass?: string;
  decliningBalancePct?: number;
  cullHistory: AssetDisposalSummary[];
}

export function formatAssetMacrsLabel(
  rawClass: string | null | undefined,
  decliningBalancePct?: number,
): string {
  if (!rawClass) return "—";
  const key = rawClass.trim().toLowerCase();
  if (key === "straight_line" || key === "straightline") return "Straight-line";
  if (
    key === "macrs27_5midmonth" ||
    key === "macrs27_5_mid_month" ||
    key === "macrs_27_5_mid_month"
  ) {
    return "27.5-yr Residential (Mid-Month)";
  }
  if (
    key === "macrs39midmonth" ||
    key === "macrs39_mid_month" ||
    key === "macrs_39_mid_month"
  ) {
    return "39-yr Nonresidential (Mid-Month)";
  }

  const dbMatch =
    /^macrs[\s_-]*(\d+(?:[._]\d+)?)(?:[\s_-]*yr)?[\s_-]*(150|200)[\s_-]*(?:%[\s_-]*)?(?:db)?$/i.exec(
      key,
    );
  if (dbMatch) {
    const yrs = dbMatch[1].replace("_", ".");
    return `MACRS ${yrs}-Yr (${dbMatch[2]}% DB)`;
  }

  const aliasMap: Record<string, string> = {
    macrs_3yr: "macrs3",
    macrs_5yr: "macrs5",
    macrs_7yr: "macrs7",
    macrs_10yr: "macrs10",
    macrs_15yr: "macrs15",
    macrs_20yr: "macrs20",
    macrs_27_5yr: "macrs27_5",
    macrs_39yr: "macrs39",
    section179: "section_179",
  };

  const canonical = aliasMap[key] ?? key;
  const baseLabel = formatMacrsClass(canonical);
  if (decliningBalancePct === 150 && !baseLabel.includes("150% DB")) {
    return `${baseLabel} (150% DB)`;
  }
  if (decliningBalancePct === 200 && !baseLabel.includes("200% DB")) {
    return `${baseLabel} (200% DB)`;
  }
  return baseLabel;
}

interface LoanHistoryDraw {
  draw_id: string;
  loan_id: string;
  date: string;
  amount: string;
  resulting_principal_balance: string;
  memo: string;
}

interface LoanHistoryPayment {
  payment_id: string;
  loan_id: string;
  date: string;
  total_payment: string;
  principal_amount: string;
  interest_amount: string;
  remaining_principal_balance: string;
  memo: string;
}

function formatNexusThreshold(info: UsStateTaxInfo): string {
  if (info.economicThresholdSales === null) {
    return "None (No statewide sales tax)";
  }
  const salesStr = `$${info.economicThresholdSales.toLocaleString("en-US")} sales`;
  if (info.economicThresholdTx !== null) {
    const connector = info.code === "NY" ? "&" : "or";
    return `${salesStr} ${connector} ${info.economicThresholdTx} tx`;
  }
  return salesStr;
}

function monthsBetweenIsoDates(startIso: string, endIso: string): number {
  const startMatch = /^(\d{4})-(\d{2})-(\d{2})/.exec(startIso.trim());
  const endMatch = /^(\d{4})-(\d{2})-(\d{2})/.exec(endIso.trim());
  if (!startMatch || !endMatch) return 0;
  const sy = Number(startMatch[1]);
  const sm = Number(startMatch[2]);
  const ey = Number(endMatch[1]);
  const em = Number(endMatch[2]);
  const diff = (ey - sy) * 12 + (em - sm);
  return diff > 0 ? diff : 0;
}

function computeScheduledMonthlyPayment(
  raw: Record<string, unknown>,
  kind: DemoLoan["kind"],
  currentPrincipal: number,
): string {
  const explicit = parseDecimal(
    (raw.monthly_payment ?? raw.scheduled_payment ?? raw.scheduled_monthly_payment) as
      | string
      | number
      | undefined,
  );
  if (explicit > 0) {
    return explicit.toFixed(2);
  }
  if (currentPrincipal <= 0) {
    return "0.00";
  }

  const aprPct = parseDecimal((raw.apr_percent ?? raw.apr ?? "0") as string | number);
  const monthlyRate = aprPct / 100 / 12;

  if (kind === "Line of Credit") {
    const interestOnly = monthlyRate > 0 ? currentPrincipal * monthlyRate : 0;
    return interestOnly.toFixed(2);
  }

  const origPrincipal = parseDecimal(raw.original_principal as string | number | undefined);
  const basePrincipal = origPrincipal > 0 ? origPrincipal : currentPrincipal;

  const rawTermPeriods = Number(raw.term_periods ?? 0);
  const rawFreq = String(raw.payment_frequency ?? "monthly").toLowerCase();
  const monthsPerPeriod =
    rawFreq === "annual" ? 12 : rawFreq === "semi_annual" ? 6 : rawFreq === "quarterly" ? 3 : 1;

  let termMonths =
    Number.isFinite(rawTermPeriods) && rawTermPeriods > 0
      ? Math.round(rawTermPeriods * monthsPerPeriod)
      : 0;

  if (termMonths <= 0) {
    const origDate = String(raw.origination_date ?? "");
    const matDate = String(raw.maturity_date ?? "");
    termMonths = monthsBetweenIsoDates(origDate, matDate);
  }

  if (termMonths > 0) {
    if (monthlyRate > 0) {
      const factor = Math.pow(1 + monthlyRate, termMonths);
      const pmt = (basePrincipal * (monthlyRate * factor)) / (factor - 1);
      return Number.isFinite(pmt) ? pmt.toFixed(2) : "0.00";
    }
    return (basePrincipal / termMonths).toFixed(2);
  }

  if (monthlyRate > 0) {
    return (currentPrincipal * monthlyRate).toFixed(2);
  }
  return "0.00";
}

function defaultPayPeriodStart(endIso: string): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(endIso);
  if (!m) return endIso;
  const dt = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  dt.setDate(dt.getDate() - 13);
  const y = dt.getFullYear();
  const mo = String(dt.getMonth() + 1).padStart(2, "0");
  const d = String(dt.getDate()).padStart(2, "0");
  return `${y}-${mo}-${d}`;
}

function extractDisposalSummary(raw: unknown): AssetDisposalSummary | null {
  if (!raw || typeof raw !== "object") return null;
  const d = raw as Record<string, unknown>;
  return {
    disposal_id: String(d.disposal_id ?? "DISP"),
    disposal_date: String(d.disposal_date ?? ""),
    culled_head_count:
      typeof d.culled_head_count === "number" ? d.culled_head_count : undefined,
    sale_proceeds: String(d.sale_proceeds ?? d.net_proceeds ?? "0.00"),
    total_gain_loss: String(d.total_gain_loss ?? "0.00"),
    is_long_term_1231: Boolean(d.is_long_term_1231),
  };
}

function extractLiveAssets(raw: unknown): RichFixedAsset[] | null {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).assets)
      ? ((raw as Record<string, unknown>).assets as unknown[])
      : null;
  if (!list) return null;
  return (list as Array<Record<string, unknown>>).map((a, idx) => {
    const partialList = Array.isArray(a.partial_disposals)
      ? (a.partial_disposals as unknown[])
          .map(extractDisposalSummary)
          .filter((x): x is AssetDisposalSummary => x !== null)
      : [];
    const fullDisposal = extractDisposalSummary(a.disposal);
    const cullHistory = fullDisposal ? [...partialList, fullDisposal] : partialList;
    return {
      id: String(a.asset_id ?? a.id ?? `FA-${idx + 1}`),
      name: String(a.name ?? "Fixed Asset"),
      inServiceDate: String(a.in_service_date ?? ""),
      macrsClass: String(a.method ?? a.category ?? "MACRS"),
      costBasis: String(a.cost_basis ?? "0.00"),
      sec179Taken: String(a.section_179_election ?? "0.00"),
      accumDepr: String(a.accumulated_depreciation ?? "0.00"),
      netBookValue: String(a.net_book_value ?? a.cost_basis ?? "0.00"),
      status: String(a.status ?? "Active") as DemoFixedAsset["status"],
      headCount: typeof a.head_count === "number" ? a.head_count : null,
      remainingHeadCount:
        typeof a.remaining_head_count === "number"
          ? a.remaining_head_count
          : typeof a.head_count === "number"
            ? a.head_count
            : null,
      livestockClass: typeof a.livestock_class === "string" ? a.livestock_class : undefined,
      decliningBalancePct:
        typeof a.declining_balance_pct === "number" ? a.declining_balance_pct : undefined,
      cullHistory,
    };
  });
}

interface LoanRow extends DemoLoan {
  /** What the loan is for, as the person wrote it when registering it. */
  notes: string;
}

function extractLiveLoans(raw: unknown): LoanRow[] | null {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).loans)
      ? ((raw as Record<string, unknown>).loans as unknown[])
      : null;
  if (!list) return null;
  return (list as Array<Record<string, unknown>>).map((l, idx) => {
    const rawKind = String(l.loan_kind ?? "Term Loan").toLowerCase();
    const kind: DemoLoan["kind"] =
      rawKind.includes("line") || rawKind.includes("loc") ? "Line of Credit" : "Term Loan";
    const principalRaw = String(
      l.current_principal_balance ??
        l.current_principal ??
        l.principal_balance ??
        l.original_principal ??
        "0.00",
    );
    const principalNum = parseDecimal(principalRaw);
    const monthlyPayment = computeScheduledMonthlyPayment(l, kind, principalNum);
    return {
      id: String(l.loan_id ?? l.id ?? `LN-${idx + 1}`),
      lender: String(l.lender_name ?? "Lender"),
      glAccount: String(l.liability_account ?? (kind === "Line of Credit" ? "2310" : "2500")),
      kind,
      principalRemaining: principalRaw,
      aprPct: String(l.apr_percent ?? l.apr ?? "0.00"),
      monthlyPayment,
      nextDueDate: String(l.next_due_date ?? l.maturity_date ?? ""),
      notes: typeof l.notes === "string" ? l.notes.trim() : "",
    };
  });
}

export function AssetsLoansTaxView() {
  const {
    activeTenant,
    tenants,
    hanaMeta,
    showAllWorkspaces,
    isLiveServerConnected,
    liveAuthenticated,
    authUser,
    setAuthModalOpen,
    inspect,
    navigate,
    pushToast,
    reportApiError,
  } = useAppState();
  const caps = useCapabilities();
  const queryClient = useQueryClient();

  const activeTenantObj = tenants.find((t) => t.slug === activeTenant);
  const activeProfile = normalizeBusinessProfile(activeTenantObj?.business_profile);
  const isAgFarm = activeProfile === "ag_farm";
  const showSalesTaxNexus = !(isAgFarm && !showAllWorkspaces);
  const profileCfg = useMemo(
    () =>
      getProfileConfig(activeProfile, {
        isLive: isLiveServerConnected,
        hasHanaSandbox: hanaMeta.active,
      }),
    [activeProfile, isLiveServerConnected, hanaMeta.active],
  );
  const [fuelTaxYear, setFuelTaxYear] = useState<number>(() => defaultTaxYear());
  const [payrollTaxYear, setPayrollTaxYear] = useState<number>(() => defaultTaxYear());
  const [expandedAssetIds, setExpandedAssetIds] = useState<Set<string>>(() => new Set());
  const [expandedLoanId, setExpandedLoanId] = useState<string | null>(null);

  // Transactional drawer state
  const [registerAssetOpen, setRegisterAssetOpen] = useState(false);
  const [runDeprOpen, setRunDeprOpen] = useState(false);
  const [disposeTarget, setDisposeTarget] = useState<DemoFixedAsset | null>(null);
  const [registerLoanOpen, setRegisterLoanOpen] = useState(false);
  const [loanActivityTarget, setLoanActivityTarget] = useState<DemoLoan | null>(null);
  const [recordFuelOpen, setRecordFuelOpen] = useState(false);

  const [taxState, setTaxState] = useState("IA");
  const [localPresetId, setLocalPresetId] = useState("");
  const [taxAmount, setTaxAmount] = useState("2500.00");

  // C2: Full PayrollRegisterImportV2Request form state
  const today = useMemo(() => todayIsoDate(), []);
  const [batchId, setBatchId] = useState(() => `PR-${today}`);
  const [providerName, setProviderName] = useState("Gusto");
  const [payPeriodStart, setPayPeriodStart] = useState(() => defaultPayPeriodStart(today));
  const [payPeriodEnd, setPayPeriodEnd] = useState(() => today);
  const [postingDate, setPostingDate] = useState(() => today);
  const [taxRemittanceDate, setTaxRemittanceDate] = useState("");
  const [payrollEnterpriseTag, setPayrollEnterpriseTag] = useState("");
  const [payrollBankAccount, setPayrollBankAccount] = useState("1100");
  const [costCenter, setCostCenter] = useState(profileCfg.books.payrollCostCenter);
  const [payrollForm, setPayrollForm] = useState<"941" | "943">(profileCfg.books.payrollForm);
  const [grossWages, setGrossWages] = useState("14800.00");
  const [h2aExemptWages, setH2aExemptWages] = useState("0.00");
  const [employerTax2230, setEmployerTax2230] = useState("1132.20");
  const [employeeWithholdings, setEmployeeWithholdings] = useState("2960.00");
  const [submittingPayroll, setSubmittingPayroll] = useState(false);
  const [reversingBatchId, setReversingBatchId] = useState<string | null>(null);
  const [reversedBatchIds, setReversedBatchIds] = useState<Set<string>>(() => new Set());

  const [nexusSummary, setNexusSummary] = useState<string | null>(null);

  useEffect(() => {
    setPayrollForm(profileCfg.books.payrollForm);
    setCostCenter(profileCfg.books.payrollCostCenter);
  }, [profileCfg.books, activeTenant]);

  const assetsQuery = useQuery({
    queryKey: ["books-assets", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.assets.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });

  const loansQuery = useQuery({
    queryKey: ["books-loans", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.loans.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });

  const accountsQuery = useQuery({
    queryKey: ["books-accounts", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.accounts.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });

  const payrollBankAccounts = useMemo<Array<{ code: string; name: string }>>(() => {
    const raw = accountsQuery.data;
    const list = Array.isArray(raw)
      ? raw
      : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).accounts)
        ? ((raw as Record<string, unknown>).accounts as unknown[])
        : [];
    const filtered = (list as Array<Record<string, unknown>>)
      .filter((a) => {
        if (typeof a?.code !== "string" || a.active === false) return false;
        const role = String(a.role ?? "").toLowerCase();
        const acctType = String(a.account_type ?? "").toLowerCase();
        return role === "bank" || (acctType.includes("asset") && a.code.startsWith("11"));
      })
      .map((a) => ({ code: String(a.code), name: String(a.name ?? a.code) }));
    return filtered.length > 0 ? filtered : [{ code: "1100", name: "Operating Checking" }];
  }, [accountsQuery.data]);

  useEffect(() => {
    if (
      payrollBankAccounts.length > 0 &&
      !payrollBankAccounts.some((a) => a.code === payrollBankAccount)
    ) {
      setPayrollBankAccount(
        payrollBankAccounts.find((a) => a.code === "1100")?.code ?? payrollBankAccounts[0].code,
      );
    }
  }, [payrollBankAccounts, payrollBankAccount]);

  const fuelSummaryQuery = useQuery({
    queryKey: ["books-fuel-summary", activeTenant, fuelTaxYear],
    queryFn: () =>
      bomcadApi.booksOp<Record<string, unknown>>(activeTenant, "books.fuel.summary", {
        year: fuelTaxYear,
      }),
    enabled: liveAuthenticated && profileCfg.showFuelTaxCredit,
    retry: false,
  });

  const fuelListQuery = useQuery({
    queryKey: ["books-fuel-list", activeTenant, fuelTaxYear],
    queryFn: () =>
      bomcadApi.booksOp<unknown>(activeTenant, "books.fuel.list", {
        year: fuelTaxYear,
      }),
    enabled: liveAuthenticated && profileCfg.showFuelTaxCredit,
    retry: false,
  });

  const payrollSummaryQuery = useQuery({
    queryKey: ["payroll-filing-summary", activeTenant, payrollTaxYear],
    queryFn: () =>
      bomcadApi.getPayrollFilingSummary(activeTenant, {
        year: payrollTaxYear,
        company: activeTenantObj?.companies?.[0],
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const payrollBatchesQuery = useQuery({
    queryKey: ["books-payroll-list", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.payroll.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });

  const payrollBatches = useMemo<Array<Record<string, unknown>>>(() => {
    const raw = payrollBatchesQuery.data;
    const list = Array.isArray(raw)
      ? raw
      : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).batches)
        ? ((raw as Record<string, unknown>).batches as unknown[])
        : [];
    return (list as Array<Record<string, unknown>>).filter(
      (b) => b && typeof b.batch_id === "string",
    );
  }, [payrollBatchesQuery.data]);

  const nexusSummaryQuery = useQuery({
    queryKey: ["nexus-summary", activeTenant, payrollTaxYear],
    queryFn: () =>
      bomcadApi.getNexusSummary(activeTenant, {
        year: payrollTaxYear,
        company: activeTenantObj?.companies?.[0],
      }),
    enabled: liveAuthenticated && showSalesTaxNexus,
    retry: false,
  });

  const loanPaymentsHistoryQuery = useQuery({
    queryKey: ["books-loan-payments", activeTenant, expandedLoanId],
    queryFn: () =>
      bomcadApi.booksOp<unknown>(activeTenant, "books.loans.payments", {
        loan_id: expandedLoanId,
      }),
    enabled: liveAuthenticated && Boolean(expandedLoanId),
    retry: false,
  });

  const loanDrawsHistoryQuery = useQuery({
    queryKey: ["books-loan-draws", activeTenant, expandedLoanId],
    queryFn: () =>
      bomcadApi.booksOp<unknown>(activeTenant, "books.loans.draws", {
        loan_id: expandedLoanId,
      }),
    enabled: liveAuthenticated && Boolean(expandedLoanId),
    retry: false,
  });

  const expandedLoanPayments = useMemo<LoanHistoryPayment[]>(() => {
    const raw = loanPaymentsHistoryQuery.data;
    const list = Array.isArray(raw)
      ? raw
      : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).payments)
        ? ((raw as Record<string, unknown>).payments as unknown[])
        : [];
    return list as LoanHistoryPayment[];
  }, [loanPaymentsHistoryQuery.data]);

  const expandedLoanDraws = useMemo<LoanHistoryDraw[]>(() => {
    const raw = loanDrawsHistoryQuery.data;
    const list = Array.isArray(raw)
      ? raw
      : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).draws)
        ? ((raw as Record<string, unknown>).draws as unknown[])
        : [];
    return list as LoanHistoryDraw[];
  }, [loanDrawsHistoryQuery.data]);

  useQueryErrorToast("Fixed assets query", assetsQuery.error, liveAuthenticated);
  useQueryErrorToast("Loans & LOC query", loansQuery.error, liveAuthenticated);

  const fuelPurchases = useMemo(() => {
    const raw = fuelListQuery.data;
    const list = Array.isArray(raw)
      ? raw
      : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).purchases)
        ? ((raw as Record<string, unknown>).purchases as unknown[])
        : [];
    return list as Array<Record<string, unknown>>;
  }, [fuelListQuery.data]);

  const liveNexusRows = useMemo(
    () => (Array.isArray(nexusSummaryQuery.data?.states) ? nexusSummaryQuery.data.states : []),
    [nexusSummaryQuery.data],
  );

  const assets = useMemo<RichFixedAsset[]>(() => {
    if (isLiveServerConnected) {
      return extractLiveAssets(assetsQuery.data) ?? [];
    }
    return DEMO_FIXED_ASSETS.map((a) => ({ ...a, headCount: null, remainingHeadCount: null, cullHistory: [] }));
  }, [assetsQuery.data, isLiveServerConnected]);

  const loans = useMemo<LoanRow[]>(() => {
    if (isLiveServerConnected) {
      return extractLiveLoans(loansQuery.data) ?? [];
    }
    return DEMO_LOANS.map((l) => ({ ...l, notes: "" }));
  }, [loansQuery.data, isLiveServerConnected]);

  const keepsFarmRegisters = profileCfg.books.moneyInTabs.includes("farm");
  const cccLoansQuery = useQuery({
    queryKey: ["ag-ccc-loans", activeTenant],
    queryFn: () => bomcadApi.listAgCccLoans(activeTenant, activeTenantObj?.companies?.[0]),
    enabled: liveAuthenticated && keepsFarmRegisters,
    retry: false,
  });
  const openCccLoans = useMemo<AgCccLoanRecord[]>(() => {
    const raw: unknown = cccLoansQuery.data;
    const list = Array.isArray(raw)
      ? raw
      : raw && typeof raw === "object" && Array.isArray((raw as { loans?: unknown }).loans)
        ? ((raw as { loans: unknown[] }).loans)
        : [];
    return (list as AgCccLoanRecord[]).filter(
      (l) => l.status === "active" || (!l.status && parseDecimal(l.remaining_principal) > 0),
    );
  }, [cccLoansQuery.data]);

  const openCccLoanInFarmRegisters = () => {
    emitNavHints({ "bomcad.books.moneyInTab": "farm", "bomcad.books.farmRegisterTab": "ccc" });
    navigate("books.money-in");
  };

  const stateInfo = getUsStateInfo(taxState) ?? US_STATES_TAX_TABLE[0];
  const stateLocalPresets = useMemo(
    () => LOCAL_JURISDICTION_PRESETS.filter((p) => p.state === stateInfo.code),
    [stateInfo.code],
  );
  const activeLocalPreset = stateLocalPresets.find((p) => p.id === localPresetId) ?? null;
  const effectiveRatePct = activeLocalPreset
    ? activeLocalPreset.combinedRatePct
    : stateInfo.typicalCombinedRatePct;
  const taxDue = parseDecimal(taxAmount) * (effectiveRatePct / 100);
  const nexusThresholdLabel = formatNexusThreshold(stateInfo);

  // Exact penny-balanced net_pay so Rust `gross_wages == employee_withholdings + net_pay` always holds
  const grossCents = Math.round(parseDecimal(grossWages) * 100);
  const h2aCents = Math.round(parseDecimal(h2aExemptWages) * 100);
  const empTaxCents = Math.round(parseDecimal(employerTax2230) * 100);
  const withholdingsCents = Math.round(parseDecimal(employeeWithholdings) * 100);
  const netPayCents = grossCents - withholdingsCents;
  const computedNetPay = (Math.max(0, netPayCents) / 100).toFixed(2);

  const handlePostPayroll = async (e: React.FormEvent) => {
    e.preventDefault();
    if (grossCents <= 0 || withholdingsCents < 0 || empTaxCents < 0 || netPayCents < 0) {
      pushToast({
        tone: "error",
        title: "Invalid payroll amounts",
        detail: "Gross wages must be positive and employee withholdings cannot exceed gross wages.",
      });
      return;
    }
    if (h2aCents < 0 || h2aCents > grossCents) {
      pushToast({
        tone: "error",
        title: "Invalid H-2A exempt wages",
        detail: "H-2A FICA-exempt wages must be between $0.00 and Gross Wages.",
      });
      return;
    }

    const isForm943 = payrollForm === "943" || h2aCents > 0;
    const resolvedBankAccount = payrollBankAccount.trim() || "1100";
    const payload: PayrollRegisterImportV2Request = {
      batch_id: batchId.trim() || `PR-${postingDate}`,
      provider_name: providerName.trim() || "Gusto",
      pay_period_start: payPeriodStart,
      pay_period_end: payPeriodEnd,
      posting_date: postingDate,
      bank_account: resolvedBankAccount,
      ...(taxRemittanceDate.trim() ? { tax_remittance_date: taxRemittanceDate.trim() } : {}),
      payroll_form: isForm943 ? "943" : "941",
      is_agricultural_form_943: isForm943,
      lines: [
        {
          cost_center: costCenter.trim() || (isForm943 ? "FARM-OPS" : "OPS-MAIN"),
          gross_wages: (grossCents / 100).toFixed(2),
          employer_taxes: (empTaxCents / 100).toFixed(2),
          employee_withholdings: (withholdingsCents / 100).toFixed(2),
          net_pay: (netPayCents / 100).toFixed(2),
          ...(h2aCents > 0
            ? {
                is_h2a_exempt: h2aCents >= grossCents,
                h2a_exempt_wages: (h2aCents / 100).toFixed(2),
              }
            : {}),
          ...(payrollEnterpriseTag.trim()
            ? { enterprise_tag: payrollEnterpriseTag.trim() }
            : {}),
        },
      ],
    };

    if (isLiveServerConnected) {
      setSubmittingPayroll(true);
      try {
        await bomcadApi.booksOp(
          activeTenant,
          "books.payroll.import",
          payload as unknown as Record<string, unknown>,
        );
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ["payroll-filing-summary", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-payroll-list", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["trial-balance", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
        ]);
        pushToast({
          tone: "ok",
          title: `Posted Form ${payload.payroll_form} Payroll Batch ${payload.batch_id}`,
          detail: `Gross ${formatMoney(grossCents / 100)}${h2aCents > 0 ? ` · H-2A Exempt ${formatMoney(h2aCents / 100)}` : ""} · Net ${formatMoney(netPayCents / 100)} · Cr 2230 ${formatMoney(empTaxCents / 100)}.`,
        });
      } catch (err) {
        reportApiError("Payroll register import", err);
      } finally {
        setSubmittingPayroll(false);
      }
      return;
    }

    pushToast({
      tone: "ok",
      title: `Posted Payroll Register (Gross ${formatMoney(grossCents / 100)})`,
      detail: `Form ${payload.payroll_form}${h2aCents > 0 ? ` · H-2A Exempt ${formatMoney(h2aCents / 100)}` : ""} · Credited GL 2230 Employer Payroll Tax Liability for ${formatMoney(empTaxCents / 100)}.`,
    });
  };

  const handleReversePayrollBatch = async (batch: Record<string, unknown>) => {
    const bId = String(batch.batch_id ?? "");
    const jeId = String(batch.payroll_journal_id ?? "");
    const taxJeId =
      typeof batch.tax_remittance_journal_id === "string"
        ? batch.tax_remittance_journal_id
        : "";
    if (!bId || !jeId) return;

    if (!isLiveServerConnected) {
      setReversedBatchIds((prev) => new Set(prev).add(bId));
      pushToast({ tone: "warn", title: `Reversed payroll batch ${bId}` });
      return;
    }

    setReversingBatchId(bId);
    try {
      await bomcadApi.booksOp(activeTenant, "books.journal.reverse", {
        entry_id: jeId,
        date: todayIsoDate(),
        reason: `Reversed payroll batch ${bId}`,
      });
      if (taxJeId) {
        await bomcadApi.booksOp(activeTenant, "books.journal.reverse", {
          entry_id: taxJeId,
          date: todayIsoDate(),
          reason: `Reversed payroll tax remittance for batch ${bId}`,
        });
      }
      setReversedBatchIds((prev) => new Set(prev).add(bId));
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["payroll-filing-summary", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-payroll-list", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["trial-balance", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "warn",
        title: `Reversed Payroll Batch ${bId}`,
        detail: `Posted balanced reversal for ${jeId}; Form 941/943 totals updated.`,
      });
    } catch (err) {
      reportApiError(`Reverse payroll batch ${bId}`, err);
    } finally {
      setReversingBatchId(null);
    }
  };

  const handleEvaluateNexus = async () => {
    if (!isLiveServerConnected) {
      setNexusSummary(
        `${stateInfo.code} (${stateInfo.name}) economic nexus threshold: ${nexusThresholdLabel} (Preview mode).`,
      );
      return;
    }
    try {
      const report = await bomcadApi.evaluateNexus(activeTenant, {
        as_of: todayIsoDate(),
        sales: [
          {
            state: stateInfo.code,
            date: todayIsoDate(),
            amount: taxAmount,
            transaction_count: 1,
          },
        ],
      });
      const evaluated = Number(report.states_evaluated ?? 51);
      const exceeded = Array.isArray(report.exceeded_states) ? report.exceeded_states.join(", ") : "None";
      setNexusSummary(`Evaluated ${evaluated} jurisdictions — Exceeded: ${exceeded || "None"}`);
      pushToast({ tone: "ok", title: `Evaluated 50-state economic nexus (${evaluated} jurisdictions)` });
    } catch (err) {
      reportApiError("Evaluate economic nexus", err);
    }
  };

  const liveError = liveAuthenticated ? (assetsQuery.error ?? loansQuery.error) : null;

  return (
    <>
      <div className="page-header">
        <div className="page-header-left">
          <h1 className="page-title">
            {showSalesTaxNexus
              ? "Fixed Assets, Loans, Payroll & 50-State Tax"
              : "Fixed Assets, Breeding Herd, Loans, Fuel Credit & Form 943"}
          </h1>
        </div>
      </div>

      {isLiveServerConnected && !authUser && (
        <div
          className="banner banner-warn"
          data-testid="assets-tax-auth-banner"
          style={{ justifyContent: "space-between", alignItems: "center" }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <LogIn size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
            <div>
              <strong>Sign in to view assets and loans</strong> — connect your session to load
              depreciation and debt schedules for <span className="mono">{activeTenant}</span>.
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
          data-testid="assets-tax-error-banner"
          style={{ justifyContent: "space-between", alignItems: "center" }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <AlertTriangle size={16} style={{ color: "var(--status-red)", flexShrink: 0 }} />
            <div>
              <strong>Unable to load assets and loans ({formatApiError(liveError).title})</strong> —{" "}
              {formatApiError(liveError).message}
            </div>
          </div>
          <button
            type="button"
            className="btn"
            onClick={() => {
              void assetsQuery.refetch();
              void loansQuery.refetch();
            }}
          >
            <RefreshCw size={13} />
            <span>Retry</span>
          </button>
        </div>
      )}

      {/* Fixed Assets Table */}
      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <Scale size={14} />
            <span>Fixed Assets Register (MACRS / Section 179 / Form 4797)</span>
          </h2>
          <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
            <span className="badge badge-teal mono">GL 1500 / 1510 / 1520 / 1590</span>
            {caps.can_post_journal && (
              <>
                <button
                  type="button"
                  className="btn"
                  onClick={() => setRunDeprOpen(true)}
                  data-testid="run-depreciation-btn"
                >
                  <Play size={12} />
                  <span>Run Depreciation</span>
                </button>
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => setRegisterAssetOpen(true)}
                  data-testid="register-asset-btn"
                >
                  <Plus size={12} />
                  <span>Register Asset</span>
                </button>
              </>
            )}
          </div>
        </div>
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th>Asset</th>
                <th>In Service</th>
                <th>MACRS</th>
                <th className="align-right">Cost Basis</th>
                <th className="align-right">Accum Depr</th>
                <th className="align-right">Net Book Value</th>
                <th className="align-right">Actions</th>
              </tr>
            </thead>
            <tbody>
              {assets.length === 0 ? (
                <tr>
                  <td colSpan={7} style={{ textAlign: "center", color: "var(--text-muted)", padding: 16 }}>
                    {liveAuthenticated && assetsQuery.isLoading
                      ? "Loading fixed assets register…"
                      : "No fixed assets registered yet."}
                  </td>
                </tr>
              ) : (
                assets.map((fa) => {
                  const hasHerd = fa.headCount != null && fa.headCount > 0;
                  const hasCulls = fa.cullHistory.length > 0;
                  const isExpanded = expandedAssetIds.has(fa.id);
                  const macrsLabel = formatAssetMacrsLabel(fa.macrsClass, fa.decliningBalancePct);
                  const accumVal = normalizeZero(parseDecimal(fa.accumDepr));
                  return (
                  <Fragment key={fa.id}>
                  <tr
                    onClick={() =>
                      inspect({
                        id: fa.id,
                        kind: hasHerd ? "Breeding Livestock Herd" : "Fixed Asset (MACRS)",
                        area: "books",
                        title: fa.name,
                        status: { label: fa.status, tone: "green" },
                        deepLink: `bomcad://${activeTenant}/books/assets/${fa.id}`,
                        sections: [
                          {
                            title: "Depreciation Basis",
                            items: [
                              { label: "In Service", value: fa.inServiceDate, mono: true },
                              { label: "MACRS Class", value: macrsLabel },
                              ...(hasHerd
                                ? [
                                    {
                                      label: "Herd Head Count",
                                      value: `${fa.remainingHeadCount ?? fa.headCount} / ${fa.headCount} head`,
                                      mono: true,
                                    },
                                  ]
                                : []),
                              { label: "Cost Basis", value: formatMoney(fa.costBasis), mono: true },
                              { label: "Sec. 179 Taken", value: formatMoney(fa.sec179Taken), mono: true },
                              { label: "Accum Depr (1590)", value: formatMoney(accumVal), mono: true },
                              { label: "Net Book Value", value: formatMoney(fa.netBookValue), mono: true },
                            ],
                          },
                        ],
                      })
                    }
                  >
                    <td>
                      <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                        <span className="cell-focal">{fa.name}</span>
                        {hasHerd && (
                          <span className="badge badge-teal mono" data-testid={`asset-head-count-${fa.id}`}>
                            {fa.remainingHeadCount ?? fa.headCount} / {fa.headCount} head
                          </span>
                        )}
                        {hasCulls && (
                          <button
                            type="button"
                            className="btn btn-ghost"
                            style={{ padding: "2px 6px", fontSize: "var(--text-xs)" }}
                            onClick={(e) => {
                              e.stopPropagation();
                              setExpandedAssetIds((prev) => {
                                const next = new Set(prev);
                                if (next.has(fa.id)) next.delete(fa.id);
                                else next.add(fa.id);
                                return next;
                              });
                            }}
                            data-testid={`asset-cull-history-btn-${fa.id}`}
                          >
                            {isExpanded ? <ChevronDown size={11} /> : <ChevronRight size={11} />}
                            <span>{fa.cullHistory.length} cull/disposal</span>
                          </button>
                        )}
                      </div>
                    </td>
                    <td className="mono" style={{ whiteSpace: "nowrap" }}>{fa.inServiceDate}</td>
                    <td>
                      <span className="badge badge-neutral" data-testid={`asset-macrs-label-${fa.id}`}>
                        {macrsLabel}
                      </span>
                    </td>
                    <td className="align-right money">{formatMoney(fa.costBasis)}</td>
                    <td
                      className={`align-right money ${accumVal > 0 ? "money-neg" : ""}`}
                      data-testid={`asset-accum-depr-${fa.id}`}
                    >
                      {accumVal > 0 ? formatMoney(-accumVal) : formatMoney(0)}
                    </td>
                    <td className="align-right money" style={{ fontWeight: 700 }}>{formatMoney(fa.netBookValue)}</td>
                    <td className="align-right" onClick={(e) => e.stopPropagation()}>
                      {fa.status.toLowerCase() === "disposed" ? (
                        <span className="badge badge-neutral">Disposed (4797)</span>
                      ) : (
                        <RowActionMenu
                          menuLabel={`Actions for asset ${fa.id}`}
                          primary={{
                            label: "Dispose / Cull",
                            disabled: !caps.can_post_journal,
                            onClick: () => setDisposeTarget(fa),
                          }}
                        />
                      )}
                    </td>
                  </tr>
                  {hasCulls && isExpanded && (
                    <tr style={{ background: "var(--bg-panel)" }} data-testid={`asset-cull-history-${fa.id}`}>
                      <td colSpan={7} style={{ padding: "8px 16px" }}>
                        <div style={{ fontSize: "var(--text-xs)", fontWeight: 600, marginBottom: 6 }}>
                          Form 4797 Cull &amp; Disposal History ({fa.cullHistory.length})
                        </div>
                        <table className="data-table" style={{ margin: 0 }}>
                          <thead>
                            <tr>
                              <th style={{ whiteSpace: "nowrap" }}>Date</th>
                              <th>Head Culled</th>
                              <th>Holding</th>
                              <th className="align-right">Proceeds</th>
                              <th className="align-right">Gain / Loss</th>
                            </tr>
                          </thead>
                          <tbody>
                            {fa.cullHistory.map((d) => (
                              <tr key={d.disposal_id}>
                                <td className="mono" style={{ whiteSpace: "nowrap" }}>{d.disposal_date}</td>
                                <td className="mono">{d.culled_head_count != null ? `${d.culled_head_count} head` : "Full asset"}</td>
                                <td>
                                  <span className="badge badge-neutral">
                                    {d.is_long_term_1231 ? "§1231 Long-Term" : "Ordinary / Short-Term"}
                                  </span>
                                </td>
                                <td className="align-right money">{formatMoney(d.sale_proceeds)}</td>
                                <td className={`align-right money ${parseDecimal(d.total_gain_loss) >= 0 ? "money-pos" : "money-neg"}`}>
                                  {formatMoney(d.total_gain_loss)}
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </td>
                    </tr>
                  )}
                  </Fragment>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </div>

      {/* Loans & LOC */}
      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <Landmark size={14} />
            <span>
              {keepsFarmRegisters
                ? "Equipment Loans, CCC Loans & Lines of Credit"
                : "Equipment Loans & Lines of Credit"}
            </span>
          </h2>
          {caps.can_post_journal && (
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => setRegisterLoanOpen(true)}
              data-testid="register-loan-btn"
            >
              <Plus size={12} />
              <span>Register Loan / LOC</span>
            </button>
          )}
        </div>
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th>Lender</th>
                <th>Type</th>
                <th>GL</th>
                <th className="align-right">APR</th>
                <th className="align-right">Principal</th>
                <th className="align-right">Payment</th>
                <th className="align-right" aria-label="Actions" />
              </tr>
            </thead>
            <tbody>
              {loans.length === 0 && openCccLoans.length === 0 ? (
                <tr>
                  <td colSpan={7} style={{ textAlign: "center", color: "var(--text-muted)", padding: 16 }}>
                    {liveAuthenticated && loansQuery.isLoading
                      ? "Loading loans and lines of credit…"
                      : "No loans or lines of credit registered yet."}
                  </td>
                </tr>
              ) : (
                loans.map((l) => {
                  const isHistoryOpen = expandedLoanId === l.id;
                  return (
                  <Fragment key={l.id}>
                  <tr
                    onClick={() =>
                      inspect({
                        id: l.id,
                        kind: l.kind,
                        area: "books",
                        title: l.lender,
                        status: { label: `${l.aprPct}% APR`, tone: "teal" },
                        deepLink: `bomcad://${activeTenant}/books/loans/${l.id}`,
                        sections: [
                          {
                            title: "Debt Schedule",
                            items: [
                              { label: "GL Liability", value: l.glAccount, mono: true },
                              { label: "Principal Remaining", value: formatMoney(l.principalRemaining), mono: true },
                              { label: "Monthly Payment", value: formatMoney(l.monthlyPayment), mono: true },
                              { label: "Maturity / Next Due", value: l.nextDueDate || "—", mono: true },
                            ],
                          },
                        ],
                      })
                    }
                  >
                    <td>
                      <div className="cell-focal">{l.lender}</div>
                      {l.notes && (
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          {l.notes}
                        </div>
                      )}
                    </td>
                    <td className="nowrap">
                      <span className="badge badge-neutral">{l.kind}</span>
                    </td>
                    <td className="mono">{l.glAccount}</td>
                    <td className="align-right mono num nowrap">{l.aprPct}%</td>
                    <td className="align-right money" style={{ fontWeight: 700 }}>
                      {formatMoney(l.principalRemaining)}
                    </td>
                    <td className="align-right money">
                      {formatMoney(l.monthlyPayment)}
                      <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>monthly</div>
                    </td>
                    <td className="align-right nowrap" onClick={(e) => e.stopPropagation()}>
                      <RowActionMenu
                        menuLabel={`Actions for ${l.lender} loan`}
                        primary={{
                          label: "Pay / Draw",
                          disabled: !caps.can_post_journal,
                          onClick: () => setLoanActivityTarget(l),
                        }}
                        secondary={{
                          label: isHistoryOpen ? "Hide" : "History",
                          onClick: () => setExpandedLoanId(isHistoryOpen ? null : l.id),
                          testId: `loan-history-btn-${l.id}`,
                        }}
                      />
                    </td>
                  </tr>
                  {isHistoryOpen && (
                    <tr style={{ background: "var(--bg-panel)" }} data-testid={`loan-history-panel-${l.id}`}>
                      <td colSpan={7} style={{ padding: "10px 14px" }}>
                        <div className="grid-2" style={{ gap: 12 }}>
                          <div>
                            <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, marginBottom: 6 }}>
                              Loan Payments ({expandedLoanPayments.length})
                            </div>
                            {loanPaymentsHistoryQuery.isLoading ? (
                              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                                Loading payment history…
                              </div>
                            ) : expandedLoanPayments.length === 0 ? (
                              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                                No loan payments recorded yet.
                              </div>
                            ) : (
                              <table className="data-table" style={{ margin: 0 }}>
                                <thead>
                                  <tr>
                                    <th style={{ whiteSpace: "nowrap" }}>Date</th>
                                    <th className="align-right">Principal</th>
                                    <th className="align-right">Interest</th>
                                    <th className="align-right">Total</th>
                                    <th className="align-right">Balance</th>
                                  </tr>
                                </thead>
                                <tbody>
                                  {expandedLoanPayments.map((pmt) => (
                                    <tr key={pmt.payment_id}>
                                      <td className="mono" style={{ whiteSpace: "nowrap" }}>{pmt.date}</td>
                                      <td className="align-right money">{formatMoney(pmt.principal_amount)}</td>
                                      <td className="align-right money">{formatMoney(pmt.interest_amount)}</td>
                                      <td className="align-right money" style={{ fontWeight: 650 }}>{formatMoney(pmt.total_payment)}</td>
                                      <td className="align-right money">{formatMoney(pmt.remaining_principal_balance)}</td>
                                    </tr>
                                  ))}
                                </tbody>
                              </table>
                            )}
                          </div>
                          <div>
                            <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, marginBottom: 6 }}>
                              Operating LOC Draws ({expandedLoanDraws.length})
                            </div>
                            {loanDrawsHistoryQuery.isLoading ? (
                              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                                Loading LOC draw history…
                              </div>
                            ) : expandedLoanDraws.length === 0 ? (
                              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                                No credit line draws recorded yet.
                              </div>
                            ) : (
                              <table className="data-table" style={{ margin: 0 }}>
                                <thead>
                                  <tr>
                                    <th style={{ whiteSpace: "nowrap" }}>Date</th>
                                    <th>Memo</th>
                                    <th className="align-right">Draw</th>
                                    <th className="align-right">Balance</th>
                                  </tr>
                                </thead>
                                <tbody>
                                  {expandedLoanDraws.map((drw) => (
                                    <tr key={drw.draw_id}>
                                      <td className="mono" style={{ whiteSpace: "nowrap" }}>{drw.date}</td>
                                      <td>{drw.memo || "Line of credit draw"}</td>
                                      <td className="align-right money" style={{ fontWeight: 650 }}>{formatMoney(drw.amount)}</td>
                                      <td className="align-right money">{formatMoney(drw.resulting_principal_balance)}</td>
                                    </tr>
                                  ))}
                                </tbody>
                              </table>
                            )}
                          </div>
                        </div>
                      </td>
                    </tr>
                  )}
                  </Fragment>
                  );
                })
              )}
              {openCccLoans.map((ccc) => (
                <tr
                  key={`ccc-${ccc.loan_id}`}
                  onClick={openCccLoanInFarmRegisters}
                  data-testid={`ccc-loan-row-${ccc.loan_id}`}
                >
                  <td>
                    <div className="cell-focal">USDA Commodity Credit Corporation</div>
                    <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                      {ccc.commodity.charAt(0).toUpperCase() + ccc.commodity.slice(1)} {ccc.crop_year} ·{" "}
                      {parseDecimal(ccc.pledged_bushels).toLocaleString("en-US")} bu pledged · matures{" "}
                      {ccc.maturity_date}
                    </div>
                  </td>
                  <td className="nowrap">
                    <span className="badge badge-neutral">CCC loan</span>
                  </td>
                  <td className="mono">{ccc.credit_account}</td>
                  <td className="align-right mono num nowrap">{ccc.apr_percent}%</td>
                  <td className="align-right money" style={{ fontWeight: 700 }}>
                    {formatMoney(ccc.remaining_principal)}
                  </td>
                  <td className="align-right nowrap" style={{ color: "var(--text-muted)" }}>
                    At maturity
                  </td>
                  <td className="align-right nowrap" onClick={(e) => e.stopPropagation()}>
                    <RowActionMenu
                      menuLabel="Actions for CCC loan"
                      primary={{
                        label: "Repay / settle",
                        disabled: !caps.can_post_journal,
                        onClick: openCccLoanInFarmRegisters,
                        testId: `ccc-loan-settle-${ccc.loan_id}`,
                      }}
                    />
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>

      {/* Form 4136 Off-Road Fuel Tax Credit (ag_farm & local_service) */}
      {profileCfg.showFuelTaxCredit && (
        <div className="card" data-testid="form-4136-fuel-card">
          <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
            <h2 className="card-title">
              <Fuel size={14} />
              <span>IRS Form 4136 Off-Road Fuel Tax Credit ({fuelTaxYear})</span>
            </h2>
            <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
              <TaxYearSelect
                value={fuelTaxYear}
                onChange={setFuelTaxYear}
                ariaLabel="Form 4136 Fuel Tax Credit Year"
                testId="tax-year-4136-select"
              />
              {caps.can_post_journal && (
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => setRecordFuelOpen(true)}
                  data-testid="record-fuel-btn"
                >
                  <Plus size={12} />
                  <span>Log Fuel Purchase</span>
                </button>
              )}
            </div>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            <div className="banner banner-info" style={{ justifyContent: "space-between", flexWrap: "wrap", gap: 8 }}>
              <span>
                Undyed Off-Road Diesel:{" "}
                <strong className="mono">
                  {String(fuelSummaryQuery.data?.undyed_off_road_diesel_gallons ?? "0")} gal
                </strong>{" "}
                ($0.243/gal) · Off-Road Gas:{" "}
                <strong className="mono">
                  {String(fuelSummaryQuery.data?.off_road_gasoline_gallons ?? "0")} gal
                </strong>{" "}
                ($0.183/gal) · Dyed Off-Road:{" "}
                <strong className="mono">
                  {String(fuelSummaryQuery.data?.dyed_off_road_diesel_gallons ?? "0")} gal
                </strong>
              </span>
              <span className="money" style={{ fontWeight: 700 }}>
                Est. Form 4136 Credit:{" "}
                {formatMoney(String(fuelSummaryQuery.data?.estimated_form_4136_credit ?? "0.00"))}
              </span>
            </div>

            {fuelPurchases.length > 0 && (
              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead>
                    <tr>
                      <th>Date</th>
                      <th>Vendor</th>
                      <th>Fuel Class</th>
                      <th className="align-right">Gallons</th>
                      <th className="align-right">Total Cost</th>
                    </tr>
                  </thead>
                  <tbody>
                    {fuelPurchases.map((fp, idx) => (
                      <tr key={String(fp.purchase_id ?? idx)}>
                        <td className="mono date-cell">{String(fp.date ?? "")}</td>
                        <td data-label="Vendor">{String(fp.vendor_name ?? "")}</td>
                        <td data-label="Fuel Class" data-testid={`fuel-kind-label-${String(fp.purchase_id ?? idx)}`}>
                          {formatFuelKind(String(fp.fuel_kind ?? ""))}
                        </td>
                        <td data-label="Gallons" className="align-right mono num">{String(fp.gallons ?? "0")}</td>
                        <td data-label="Total Cost" className="align-right money">{formatMoney(String(fp.total_cost ?? "0"))}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </div>
      )}

      {/* Payroll register import */}
      <form className="card" onSubmit={handlePostPayroll}>
        <div className="card-header">
          <h2 className="card-title">
            <Users size={14} />
            <span>Payroll Register Import (GL 2230 · Form {payrollForm})</span>
          </h2>
          <span className="badge badge-teal mono">
            {payrollForm === "943" ? "Form 943 Ag" : "Form 941"}
          </span>
        </div>
        <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="pr-batch-id">Batch ID</label>
              <input
                id="pr-batch-id"
                className="input mono"
                value={batchId}
                onChange={(e) => setBatchId(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="pr-provider">Payroll Provider</label>
              <input
                id="pr-provider"
                className="input"
                value={providerName}
                onChange={(e) => setProviderName(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="pr-cost-center">Cost Center</label>
              <input
                id="pr-cost-center"
                className="input mono"
                value={costCenter}
                onChange={(e) => setCostCenter(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="pr-form">IRS Payroll Form</label>
              <select
                id="pr-form"
                className="select mono"
                value={payrollForm}
                onChange={(e) => setPayrollForm(e.target.value === "943" ? "943" : "941")}
              >
                <option value="941">Form 941 (Quarterly General)</option>
                <option value="943">Form 943 (Agricultural Payroll)</option>
              </select>
            </div>
          </div>

          <div className="form-grid">
            <div className="field">
              <label htmlFor="pr-start">Pay Period Start</label>
              <input
                id="pr-start"
                type="date"
                className="input mono"
                value={payPeriodStart}
                onChange={(e) => setPayPeriodStart(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="pr-end">Pay Period End</label>
              <input
                id="pr-end"
                type="date"
                className="input mono"
                value={payPeriodEnd}
                onChange={(e) => setPayPeriodEnd(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="pr-post-date">Posting Date</label>
              <input
                id="pr-post-date"
                type="date"
                className="input mono"
                value={postingDate}
                onChange={(e) => setPostingDate(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="pr-tax-remit-date">Tax Remittance Date</label>
              <input
                id="pr-tax-remit-date"
                type="date"
                className="input mono"
                value={taxRemittanceDate}
                onChange={(e) => setTaxRemittanceDate(e.target.value)}
                data-testid="payroll-tax-remittance-date-input"
              />
            </div>
            <div className="field">
              <label htmlFor="pr-bank-account">Bank Account</label>
              <select
                id="pr-bank-account"
                className="select mono"
                value={payrollBankAccount}
                onChange={(e) => setPayrollBankAccount(e.target.value)}
                data-testid="payroll-bank-account-select"
              >
                {payrollBankAccounts.map((acct) => (
                  <option key={acct.code} value={acct.code}>
                    {acct.code} — {acct.name}
                  </option>
                ))}
              </select>
            </div>
            <div className="field">
              <label htmlFor="pr-enterprise-tag">Enterprise Tag</label>
              <input
                id="pr-enterprise-tag"
                className="input"
                placeholder={isAgFarm ? "e.g. orchard-2026" : "Optional"}
                value={payrollEnterpriseTag}
                onChange={(e) => setPayrollEnterpriseTag(e.target.value)}
                data-testid="payroll-enterprise-tag-input"
              />
            </div>
          </div>

          <div className="form-grid">
            <div className="field">
              <label htmlFor="pr-gross">
                {isAgFarm ? "Gross Wages (6220 Labor Hired)" : "Gross Wages (5300 / 6010)"}
              </label>
              <input
                id="pr-gross"
                className="input mono num"
                value={grossWages}
                onChange={(e) => setGrossWages(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="pr-h2a-exempt">H-2A Exempt Wages (IRC §3121)</label>
              <input
                id="pr-h2a-exempt"
                className="input mono num"
                placeholder="0.00"
                value={h2aExemptWages}
                onChange={(e) => setH2aExemptWages(e.target.value)}
                data-testid="payroll-h2a-exempt-input"
              />
            </div>
            <div className="field">
              <label htmlFor="pr-withholdings">Employee Withholdings (2220)</label>
              <input
                id="pr-withholdings"
                className="input mono num"
                value={employeeWithholdings}
                onChange={(e) => setEmployeeWithholdings(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="pr-2230">Employer Payroll Tax (2230)</label>
              <input
                id="pr-2230"
                className="input mono num"
                value={employerTax2230}
                onChange={(e) => setEmployerTax2230(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="pr-net">Net Pay (Cr {payrollBankAccount})</label>
              <input
                id="pr-net"
                className="input mono num"
                value={computedNetPay}
                readOnly
              />
            </div>
          </div>

          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
            <button
              type="submit"
              className="btn btn-primary"
              disabled={submittingPayroll || netPayCents < 0 || !caps.can_post_journal}
            >
              {submittingPayroll ? "Posting Payroll…" : "Post Payroll Journal (Cr 2230)"}
            </button>
            <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
              Cr {payrollBankAccount} {formatMoney(Math.max(0, netPayCents) / 100)} · Cr 2220 {formatMoney(withholdingsCents / 100)} · Cr 2230 {formatMoney(empTaxCents / 100)}
            </span>
          </div>
        </div>
      </form>

      {/* Live Form 941 / 943 Payroll Annual Filing Summary */}
      {liveAuthenticated && payrollSummaryQuery.data && (
        <div className="card" data-testid="payroll-filing-summary-card">
          <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
            <h2 className="card-title">
              <FileSpreadsheet size={14} />
              <span>IRS Form 941 / Form 943 Payroll Filing Summary ({payrollTaxYear})</span>
            </h2>
            <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
              <TaxYearSelect
                value={payrollTaxYear}
                onChange={setPayrollTaxYear}
                ariaLabel="Form 943 Payroll Filing Tax Year"
                testId="tax-year-943-select"
              />
              <span className="badge badge-teal mono">
                941:{" "}
                {Number(
                  (payrollSummaryQuery.data.form_941 as Record<string, unknown> | undefined)
                    ?.batch_count ??
                    payrollSummaryQuery.data.form_941_batch_count ??
                    0,
                )}{" "}
                · 943:{" "}
                {Number(
                  (payrollSummaryQuery.data.form_943 as Record<string, unknown> | undefined)
                    ?.batch_count ??
                    payrollSummaryQuery.data.form_943_batch_count ??
                    0,
                )}
              </span>
            </div>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            {(() => {
              const d = payrollSummaryQuery.data as Record<string, unknown>;
              const s = (
                d.totals && typeof d.totals === "object" ? d.totals : d
              ) as Record<string, unknown>;
              return (
                <div className="inspector-kv">
                  <span className="inspector-k">Total Gross Wages</span>
                  <span className="inspector-v money" data-testid="payroll-summary-gross">
                    {formatMoney(String(s.gross_wages ?? d.total_gross_wages ?? "0"))}
                  </span>
                  <span className="inspector-k">FICA-Subject Wages</span>
                  <span className="inspector-v money" data-testid="payroll-summary-fica">
                    {formatMoney(String(s.fica_subject_wages ?? d.total_fica_subject_wages ?? "0"))}
                  </span>
                  <span className="inspector-k">H-2A FICA-Exempt Wages</span>
                  <span className="inspector-v money" data-testid="payroll-summary-h2a">
                    {formatMoney(String(s.h2a_exempt_wages ?? d.total_h2a_exempt_wages ?? "0"))}
                  </span>
                  <span className="inspector-k">Employer Taxes (GL 2230)</span>
                  <span className="inspector-v money" data-testid="payroll-summary-employer-tax">
                    {formatMoney(String(s.employer_taxes ?? d.total_employer_taxes ?? "0"))}
                  </span>
                  <span className="inspector-k">Employee Withholdings (GL 2220)</span>
                  <span className="inspector-v money" data-testid="payroll-summary-withholdings">
                    {formatMoney(
                      String(s.employee_withholdings ?? d.total_employee_withholdings ?? "0"),
                    )}
                  </span>
                  <span className="inspector-k">Net Pay Disbursed</span>
                  <span
                    className="inspector-v money"
                    style={{ fontWeight: 700 }}
                    data-testid="payroll-summary-net"
                  >
                    {formatMoney(String(s.net_pay ?? d.total_net_pay ?? "0"))}
                  </span>
                </div>
              );
            })()}

            {/* Posted Payroll Batches Register with Reverse / Void */}
            {payrollBatches.length > 0 && (
              <div className="table-wrap" data-testid="payroll-batches-register">
                <table className="data-table stack-on-phone">
                  <thead>
                    <tr>
                      <th>Batch ID</th>
                      <th>Form</th>
                      <th>Provider</th>
                      <th className="align-right">Gross Wages</th>
                      <th className="align-right">H-2A Exempt</th>
                      <th className="align-right">Net Pay</th>
                      <th className="align-right">Action</th>
                    </tr>
                  </thead>
                  <tbody>
                    {payrollBatches.map((b) => {
                      const bId = String(b.batch_id ?? "");
                      const isReversed = Boolean(b.is_reversed) || reversedBatchIds.has(bId);
                      const busy = reversingBatchId === bId;
                      return (
                        <tr key={bId} style={{ opacity: isReversed ? 0.6 : 1 }}>
                          <td className="mono">{bId}</td>
                          <td data-label="Form">
                            <span className="badge badge-teal mono">
                              Form {String(b.payroll_form ?? "941")}
                            </span>
                          </td>
                          <td data-label="Provider">{String(b.provider_name ?? "Payroll")}</td>
                          <td data-label="Gross Wages" className="align-right money">
                            {formatMoney(String(b.total_gross_wages ?? "0"))}
                          </td>
                          <td data-label="H-2A Exempt" className="align-right money">
                            {formatMoney(String(b.total_h2a_exempt_wages ?? "0"))}
                          </td>
                          <td data-label="Net Pay" className="align-right money">
                            {formatMoney(String(b.total_net_pay ?? "0"))}
                          </td>
                          <td className="align-right">
                            {isReversed ? (
                              <span className="badge badge-orange">Reversed</span>
                            ) : (
                              <RowActionMenu
                                menuLabel={`Actions for payroll batch ${bId}`}
                                primary={{
                                  label: busy ? "Reversing…" : "Reverse / Void",
                                  tone: "danger",
                                  disabled: busy || !caps.can_post_journal,
                                  onClick: () => void handleReversePayrollBatch(b),
                                  testId: `payroll-reverse-btn-${bId}`,
                                }}
                              />
                            )}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </div>
      )}

      {/* 50-state sales tax and nexus quoter */}
      {showSalesTaxNexus && (
      <div className="card" data-testid="sales-tax-nexus-card">
        <div className="card-header">
          <h2 className="card-title">
            <Calculator size={14} />
            <span>50-State Sales Tax & Economic Nexus Quoter</span>
          </h2>
          <span className="badge badge-neutral mono">{US_STATES_TAX_TABLE.length} jurisdictions</span>
        </div>
        <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="tax-state">Destination State (50 States + DC)</label>
              <select
                id="tax-state"
                className="select"
                data-testid="tax-state-select"
                value={taxState}
                onChange={(e) => {
                  setTaxState(e.target.value);
                  setLocalPresetId("");
                }}
              >
                {US_STATES_TAX_TABLE.map((info) => (
                  <option key={info.code} value={info.code}>
                    {info.code} — {info.name} ({info.defaultRatePct.toFixed(2)}% base /{" "}
                    {info.typicalCombinedRatePct.toFixed(2)}% avg)
                  </option>
                ))}
              </select>
            </div>
            <div className="field">
              <label htmlFor="tax-amt">Taxable Subtotal ($)</label>
              <input
                id="tax-amt"
                className="input mono num"
                value={taxAmount}
                onChange={(e) => setTaxAmount(e.target.value)}
              />
            </div>
          </div>

          {stateLocalPresets.length > 0 && (
            <div className="field">
              <label htmlFor="tax-local-preset">Local Jurisdiction Preset ({stateInfo.code})</label>
              <select
                id="tax-local-preset"
                className="select"
                value={localPresetId}
                onChange={(e) => setLocalPresetId(e.target.value)}
              >
                <option value="">
                  Statewide Average Combined ({stateInfo.typicalCombinedRatePct.toFixed(3)}%)
                </option>
                {stateLocalPresets.map((preset) => (
                  <option key={preset.id} value={preset.id}>
                    {preset.city}
                    {preset.county ? ` (${preset.county} Co.)` : ""} — {preset.combinedRatePct.toFixed(3)}%
                  </option>
                ))}
              </select>
            </div>
          )}

          <div className="banner banner-info" style={{ justifyContent: "space-between", alignItems: "center" }}>
            <div>
              <strong>
                {stateInfo.code}
                {activeLocalPreset ? ` · ${activeLocalPreset.city}` : ""} Rate: {effectiveRatePct.toFixed(3)}%
              </strong>
              <div style={{ fontSize: "var(--text-xs)" }}>
                State Base: {stateInfo.defaultRatePct.toFixed(3)}% · Economic Nexus: {nexusThresholdLabel}
              </div>
              {(activeLocalPreset?.notes ?? stateInfo.notes) && (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 2 }}>
                  {activeLocalPreset?.notes ?? stateInfo.notes}
                </div>
              )}
            </div>
            <div className="money" style={{ fontSize: "var(--text-lg)", fontWeight: 700 }}>
              {formatMoney(taxDue)}
            </div>
          </div>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
            <button type="button" className="btn" onClick={() => void handleEvaluateNexus()}>
              Evaluate 50-State Nexus
            </button>
            {nexusSummary && (
              <span style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                {nexusSummary}
              </span>
            )}
          </div>

          {liveNexusRows.length > 0 && (
            <div className="table-wrap" data-testid="live-nexus-summary-table">
              <table className="data-table stack-on-phone">
                <thead>
                  <tr>
                    <th>State</th>
                    <th className="align-right">YTD Sales</th>
                    <th className="align-right">Tx</th>
                    <th>Nexus Status</th>
                  </tr>
                </thead>
                <tbody>
                  {liveNexusRows.map((row) => (
                    <tr key={row.state}>
                      <td className="mono" style={{ fontWeight: 700 }}>{row.state}</td>
                      <td data-label="YTD Sales" className="align-right money">{formatMoney(row.gross_sales)}</td>
                      <td data-label="Tx" className="align-right mono num">{row.tx_count}</td>
                      <td data-label="Nexus Status">
                        <span className={`badge ${row.nexus_triggered ? "badge-red" : "badge-green"}`}>
                          {row.nexus_triggered ? "Nexus Triggered" : "Below Threshold"}
                        </span>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </div>
      )}

      {/* Transactional Drawers */}
      <RegisterFixedAssetModal
        open={registerAssetOpen}
        onClose={() => setRegisterAssetOpen(false)}
        existingAssets={assets}
        isAgFarm={isAgFarm}
      />

      <RunDepreciationModal
        open={runDeprOpen}
        onClose={() => setRunDeprOpen(false)}
      />

      <DisposeAssetModal
        open={Boolean(disposeTarget)}
        onClose={() => setDisposeTarget(null)}
        asset={disposeTarget}
      />

      <RegisterLoanModal
        open={registerLoanOpen}
        onClose={() => setRegisterLoanOpen(false)}
      />

      <LoanActivityModal
        open={Boolean(loanActivityTarget)}
        onClose={() => setLoanActivityTarget(null)}
        loan={loanActivityTarget}
      />

      <RecordFuelPurchaseModal
        open={recordFuelOpen}
        onClose={() => setRecordFuelOpen(false)}
        defaultFarmingUse={isAgFarm}
      />
    </>
  );
}
