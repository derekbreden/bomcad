import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  Calculator,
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
import {
  DEMO_FIXED_ASSETS,
  DEMO_LOANS,
  type DemoFixedAsset,
  type DemoLoan,
} from "../../data/demoWorkspace";
import { formatMoney, parseDecimal, todayIsoDate } from "../../lib/format";
import { getProfileConfig, normalizeBusinessProfile } from "../../lib/profiles";
import {
  LOCAL_JURISDICTION_PRESETS,
  US_STATES_TAX_TABLE,
  getUsStateInfo,
  type UsStateTaxInfo,
} from "../../lib/states";
import { useAppState } from "../../state/AppStateContext";
import type { PayrollRegisterImportV2Request } from "../../types/domain";
import {
  DisposeAssetModal,
  LoanActivityModal,
  RecordFuelPurchaseModal,
  RegisterFixedAssetModal,
  RegisterLoanModal,
  RunDepreciationModal,
} from "./components/AssetLoanFuelModals";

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

function extractLiveAssets(raw: unknown): DemoFixedAsset[] | null {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).assets)
      ? ((raw as Record<string, unknown>).assets as unknown[])
      : null;
  if (!list) return null;
  return (list as Array<Record<string, unknown>>).map((a, idx) => ({
    id: String(a.asset_id ?? a.id ?? `FA-${idx + 1}`),
    name: String(a.name ?? "Fixed Asset"),
    inServiceDate: String(a.in_service_date ?? ""),
    macrsClass: String(a.method ?? a.category ?? "MACRS"),
    costBasis: String(a.cost_basis ?? "0.00"),
    sec179Taken: String(a.section_179_election ?? "0.00"),
    accumDepr: String(a.accumulated_depreciation ?? "0.00"),
    netBookValue: String(a.net_book_value ?? a.cost_basis ?? "0.00"),
    status: String(a.status ?? "Active") as DemoFixedAsset["status"],
  }));
}

function extractLiveLoans(raw: unknown): DemoLoan[] | null {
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
    };
  });
}

export function AssetsLoansTaxView() {
  const {
    activeTenant,
    tenants,
    hanaMeta,
    isLiveServerConnected,
    liveAuthenticated,
    authUser,
    setAuthModalOpen,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();

  const activeTenantObj = tenants.find((t) => t.slug === activeTenant);
  const activeProfile = normalizeBusinessProfile(activeTenantObj?.business_profile);
  const isAgFarm = activeProfile === "ag_farm";
  const profileCfg = useMemo(
    () =>
      getProfileConfig(activeProfile, {
        isLive: isLiveServerConnected,
        hasHanaSandbox: hanaMeta.active,
      }),
    [activeProfile, isLiveServerConnected, hanaMeta.active],
  );
  const currentTaxYear = new Date().getFullYear();

  // Phase 2 transactional drawer state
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
  const [costCenter, setCostCenter] = useState(() => (isAgFarm ? "FARM-OPS" : "OPS-MAIN"));
  const [payrollForm, setPayrollForm] = useState<"941" | "943">(() => (isAgFarm ? "943" : "941"));
  const [grossWages, setGrossWages] = useState("14800.00");
  const [employerTax2230, setEmployerTax2230] = useState("1132.20");
  const [employeeWithholdings, setEmployeeWithholdings] = useState("2960.00");
  const [submittingPayroll, setSubmittingPayroll] = useState(false);

  const [nexusSummary, setNexusSummary] = useState<string | null>(null);

  useEffect(() => {
    setPayrollForm(isAgFarm ? "943" : "941");
    setCostCenter((prev) =>
      prev === "FARM-OPS" || prev === "OPS-MAIN" ? (isAgFarm ? "FARM-OPS" : "OPS-MAIN") : prev,
    );
  }, [isAgFarm, activeTenant]);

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

  const fuelSummaryQuery = useQuery({
    queryKey: ["books-fuel-summary", activeTenant, currentTaxYear],
    queryFn: () =>
      bomcadApi.booksOp<Record<string, unknown>>(activeTenant, "books.fuel.summary", {
        year: currentTaxYear,
      }),
    enabled: liveAuthenticated && profileCfg.showFuelTaxCredit,
    retry: false,
  });

  const fuelListQuery = useQuery({
    queryKey: ["books-fuel-list", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.fuel.list", {}),
    enabled: liveAuthenticated && profileCfg.showFuelTaxCredit,
    retry: false,
  });

  const payrollSummaryQuery = useQuery({
    queryKey: ["payroll-filing-summary", activeTenant, currentTaxYear],
    queryFn: () =>
      bomcadApi.getPayrollFilingSummary(activeTenant, {
        year: currentTaxYear,
        company: activeTenantObj?.companies?.[0],
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const nexusSummaryQuery = useQuery({
    queryKey: ["nexus-summary", activeTenant, currentTaxYear],
    queryFn: () =>
      bomcadApi.getNexusSummary(activeTenant, {
        year: currentTaxYear,
        company: activeTenantObj?.companies?.[0],
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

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

  const assets = useMemo<DemoFixedAsset[]>(() => {
    if (isLiveServerConnected) {
      return extractLiveAssets(assetsQuery.data) ?? [];
    }
    return DEMO_FIXED_ASSETS;
  }, [assetsQuery.data, isLiveServerConnected]);

  const loans = useMemo<DemoLoan[]>(() => {
    if (isLiveServerConnected) {
      return extractLiveLoans(loansQuery.data) ?? [];
    }
    return DEMO_LOANS;
  }, [loansQuery.data, isLiveServerConnected]);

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

    const isForm943 = payrollForm === "943";
    const payload: PayrollRegisterImportV2Request = {
      batch_id: batchId.trim() || `PR-${postingDate}`,
      provider_name: providerName.trim() || "Gusto",
      pay_period_start: payPeriodStart,
      pay_period_end: payPeriodEnd,
      posting_date: postingDate,
      bank_account: "1100",
      payroll_form: isForm943 ? "943" : "941",
      is_agricultural_form_943: isForm943,
      lines: [
        {
          cost_center: costCenter.trim() || (isForm943 ? "FARM-OPS" : "OPS-MAIN"),
          gross_wages: (grossCents / 100).toFixed(2),
          employer_taxes: (empTaxCents / 100).toFixed(2),
          employee_withholdings: (withholdingsCents / 100).toFixed(2),
          net_pay: (netPayCents / 100).toFixed(2),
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
        await queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] });
        await queryClient.invalidateQueries({ queryKey: ["trial-balance", activeTenant] });
        await queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] });
        pushToast({
          tone: "ok",
          title: `Posted Form ${payload.payroll_form} Payroll Batch ${payload.batch_id}`,
          detail: `Gross ${formatMoney(grossCents / 100)} · Net ${formatMoney(netPayCents / 100)} · Cr 2230 ${formatMoney(empTaxCents / 100)}.`,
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
      detail: `Form ${payload.payroll_form} · Credited GL 2230 Employer Payroll Tax Liability for ${formatMoney(empTaxCents / 100)}.`,
    });
  };

  const handleEvaluateNexus = async () => {
    if (!isLiveServerConnected) {
      setNexusSummary(
        `${stateInfo.code} (${stateInfo.name}) economic nexus threshold: ${nexusThresholdLabel} (Local Studio Preview).`,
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
      <div className="view-header">
        <div>
          <h1 className="view-title">Fixed Assets, Loans, Payroll & 50-State Tax</h1>
          <p className="view-subtitle">
            MACRS / Sec 179 / Form 4797 assets, Term Loans & LOC (2310 / 2500), Employer Payroll Tax (2230), and 50-state tax nexus.
          </p>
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
              <strong>Sign in required for live fixed assets & loan registers</strong> — sign in to load live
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
              <strong>Failed to load live assets/loans ({formatApiError(liveError).title})</strong> —{" "}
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
            <span className="badge badge-teal mono">GL 1510 / 1520 / 1590</span>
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
          </div>
        </div>
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th>Asset ID</th>
                <th>Description</th>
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
                  <td colSpan={8} style={{ textAlign: "center", color: "var(--text-muted)", padding: 16 }}>
                    {liveAuthenticated && assetsQuery.isLoading
                      ? "Loading fixed assets register…"
                      : "No fixed assets registered yet."}
                  </td>
                </tr>
              ) : (
                assets.map((fa) => (
                  <tr
                    key={fa.id}
                    onClick={() =>
                      inspect({
                        id: fa.id,
                        kind: "Fixed Asset (MACRS)",
                        area: "books",
                        title: fa.name,
                        status: { label: fa.status, tone: "green" },
                        deepLink: `bomcad://${activeTenant}/books/assets/${fa.id}`,
                        sections: [
                          {
                            title: "Depreciation Basis",
                            items: [
                              { label: "In Service", value: fa.inServiceDate, mono: true },
                              { label: "MACRS Class", value: fa.macrsClass },
                              { label: "Cost Basis", value: formatMoney(fa.costBasis), mono: true },
                              { label: "Sec. 179 Taken", value: formatMoney(fa.sec179Taken), mono: true },
                              { label: "Accum Depr (1590)", value: formatMoney(fa.accumDepr), mono: true },
                              { label: "Net Book Value", value: formatMoney(fa.netBookValue), mono: true },
                            ],
                          },
                        ],
                      })
                    }
                  >
                    <td className="mono" style={{ fontWeight: 700 }}>{fa.id}</td>
                    <td>{fa.name}</td>
                    <td className="mono">{fa.inServiceDate}</td>
                    <td><span className="badge badge-neutral">{fa.macrsClass}</span></td>
                    <td className="align-right money">{formatMoney(fa.costBasis)}</td>
                    <td className="align-right money money-neg">-{formatMoney(fa.accumDepr)}</td>
                    <td className="align-right money" style={{ fontWeight: 700 }}>{formatMoney(fa.netBookValue)}</td>
                    <td className="align-right" onClick={(e) => e.stopPropagation()}>
                      {fa.status.toLowerCase() === "disposed" ? (
                        <span className="badge badge-neutral">Disposed (4797)</span>
                      ) : (
                        <button
                          type="button"
                          className="btn btn-ghost"
                          onClick={() => setDisposeTarget(fa)}
                        >
                          Dispose / Cull
                        </button>
                      )}
                    </td>
                  </tr>
                ))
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
            <span>Equipment Loans & Revolving Line of Credit (2310 / 2500 / 2510)</span>
          </h2>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => setRegisterLoanOpen(true)}
            data-testid="register-loan-btn"
          >
            <Plus size={12} />
            <span>Register Loan / LOC</span>
          </button>
        </div>
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th>Loan ID</th>
                <th>Lender</th>
                <th>GL</th>
                <th>Type</th>
                <th className="align-right">APR</th>
                <th className="align-right">Principal Bal</th>
                <th className="align-right">Monthly Pmt</th>
                <th className="align-right">Actions</th>
              </tr>
            </thead>
            <tbody>
              {loans.length === 0 ? (
                <tr>
                  <td colSpan={8} style={{ textAlign: "center", color: "var(--text-muted)", padding: 16 }}>
                    {liveAuthenticated && loansQuery.isLoading
                      ? "Loading loans and lines of credit…"
                      : "No loans or lines of credit registered yet."}
                  </td>
                </tr>
              ) : (
                loans.map((l) => (
                  <tr
                    key={l.id}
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
                    <td className="mono" style={{ fontWeight: 700 }}>{l.id}</td>
                    <td>{l.lender}</td>
                    <td className="mono">{l.glAccount}</td>
                    <td><span className="badge badge-neutral">{l.kind}</span></td>
                    <td className="align-right mono num">{l.aprPct}%</td>
                    <td className="align-right money" style={{ fontWeight: 700 }}>{formatMoney(l.principalRemaining)}</td>
                    <td className="align-right money">{formatMoney(l.monthlyPayment)}</td>
                    <td className="align-right" onClick={(e) => e.stopPropagation()}>
                      <button
                        type="button"
                        className="btn btn-ghost"
                        onClick={() => setLoanActivityTarget(l)}
                      >
                        Pay / Draw / Schedule
                      </button>
                    </td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      </div>

      {/* Form 4136 Off-Road Fuel Tax Credit (ag_farm & local_service) */}
      {profileCfg.showFuelTaxCredit && (
        <div className="card" data-testid="form-4136-fuel-card">
          <div className="card-header">
            <h2 className="card-title">
              <Fuel size={14} />
              <span>IRS Form 4136 Off-Road Fuel Tax Credit ({currentTaxYear})</span>
            </h2>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => setRecordFuelOpen(true)}
              data-testid="record-fuel-btn"
            >
              <Plus size={12} />
              <span>Log Fuel Purchase</span>
            </button>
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
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>ID</th>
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
                        <td className="mono">{String(fp.purchase_id ?? "")}</td>
                        <td className="mono">{String(fp.date ?? "")}</td>
                        <td>{String(fp.vendor_name ?? "")}</td>
                        <td className="mono">{String(fp.fuel_kind ?? "")}</td>
                        <td className="align-right mono num">{String(fp.gallons ?? "0")}</td>
                        <td className="align-right money">{formatMoney(String(fp.total_cost ?? "0"))}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </div>
      )}

      <div className="grid-2">
        {/* Payroll 2230 Import (C2: PayrollRegisterImportV2Request) */}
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
            </div>

            <div className="form-grid">
              <div className="field">
                <label htmlFor="pr-gross">Gross Wages (5300 / 6010)</label>
                <input
                  id="pr-gross"
                  className="input mono num"
                  value={grossWages}
                  onChange={(e) => setGrossWages(e.target.value)}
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
                <label htmlFor="pr-net">Net Pay (Cr 1100 Checking)</label>
                <input
                  id="pr-net"
                  className="input mono num"
                  value={computedNetPay}
                  readOnly
                />
              </div>
            </div>

            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
              <button type="submit" className="btn btn-primary" disabled={submittingPayroll || netPayCents < 0}>
                {submittingPayroll ? "Posting Payroll…" : "Post Payroll Journal (Cr 2230)"}
              </button>
              <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                Cr 1100 {formatMoney(Math.max(0, netPayCents) / 100)} · Cr 2220 {formatMoney(withholdingsCents / 100)} · Cr 2230 {formatMoney(empTaxCents / 100)}
              </span>
            </div>
          </div>
        </form>

        {/* 50-State + DC Sales Tax & Nexus Quoter */}
        <div className="card">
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
                <table className="data-table">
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
                        <td className="align-right money">{formatMoney(row.gross_sales)}</td>
                        <td className="align-right mono num">{row.tx_count}</td>
                        <td>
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
      </div>

      {/* Live Form 941 / 943 Payroll Annual Filing Summary */}
      {liveAuthenticated && payrollSummaryQuery.data && (
        <div className="card" data-testid="payroll-filing-summary-card">
          <div className="card-header">
            <h2 className="card-title">
              <FileSpreadsheet size={14} />
              <span>IRS Form 941 / Form 943 Payroll Filing Summary ({currentTaxYear})</span>
            </h2>
            <span className="badge badge-teal mono">
              941: {Number((payrollSummaryQuery.data.totals as Record<string, unknown> | undefined)?.form_941_batch_count ?? payrollSummaryQuery.data.form_941_batch_count ?? 0)} ·
              943: {Number((payrollSummaryQuery.data.totals as Record<string, unknown> | undefined)?.form_943_batch_count ?? payrollSummaryQuery.data.form_943_batch_count ?? 0)}
            </span>
          </div>
          <div className="card-body">
            {(() => {
              const s = (payrollSummaryQuery.data.totals ?? payrollSummaryQuery.data) as Record<string, unknown>;
              return (
                <div className="inspector-kv">
                  <span className="inspector-k">Total Gross Wages</span>
                  <span className="inspector-v money">{formatMoney(String(s.total_gross_wages ?? "0"))}</span>
                  <span className="inspector-k">FICA-Subject Wages</span>
                  <span className="inspector-v money">{formatMoney(String(s.total_fica_subject_wages ?? "0"))}</span>
                  <span className="inspector-k">H-2A FICA-Exempt Wages</span>
                  <span className="inspector-v money">{formatMoney(String(s.total_h2a_exempt_wages ?? "0"))}</span>
                  <span className="inspector-k">Employer Taxes (GL 2230)</span>
                  <span className="inspector-v money">{formatMoney(String(s.total_employer_taxes ?? "0"))}</span>
                  <span className="inspector-k">Employee Withholdings (GL 2220)</span>
                  <span className="inspector-v money">{formatMoney(String(s.total_employee_withholdings ?? "0"))}</span>
                  <span className="inspector-k">Net Pay Disbursed</span>
                  <span className="inspector-v money" style={{ fontWeight: 700 }}>{formatMoney(String(s.total_net_pay ?? "0"))}</span>
                </div>
              );
            })()}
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
