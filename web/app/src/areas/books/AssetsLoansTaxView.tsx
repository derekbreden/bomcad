import { Fragment, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { ChevronDown, ChevronRight, LogIn, Play, Plus } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { RowActionMenu } from "../../components/RowActionMenu";
import {
  DEMO_FIXED_ASSETS,
  DEMO_LOANS,
  type DemoFixedAsset,
  type DemoLoan,
} from "../../data/demoWorkspace";
import { formatFuelKind, formatMacrsClass } from "../../lib/enumLabels";
import { formatMoney, formatShortDate, normalizeZero, parseDecimal } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { getDestinationDisplayLabel, getProfileConfig, normalizeBusinessProfile } from "../../lib/profiles";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { AgCccLoanRecord } from "../../types/domain";
import {
  DisposeAssetModal,
  RecordFuelPurchaseModal,
  RegisterFixedAssetModal,
  RegisterLoanModal,
  RunDepreciationModal,
} from "./components/AssetLoanFuelModals";
import { defaultTaxYear, TaxYearSelect } from "./components/CompanyTaxInfoModal";
import { LoadErrorBanner } from "./components/LoadErrorBanner";
import { LoanActivityModal, type LoanPayment, type LoanRow, frequencyLabel, paymentReference } from "./components/LoanActivityModal";
import { PayrollPanel } from "./components/PayrollPanel";
import { SalesTaxPanel } from "./components/SalesTaxPanel";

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
    return {
      id: String(l.loan_id ?? l.id ?? `LN-${idx + 1}`),
      lender: String(l.lender_name ?? "Lender"),
      glAccount: String(l.liability_account ?? (kind === "Line of Credit" ? "2310" : "2500")),
      kind,
      principalRemaining: principalRaw,
      aprPct: String(l.apr_percent ?? l.apr ?? "0.00"),
      scheduledPayment: String(l.scheduled_payment ?? "0"),
      paymentFrequency: (l.payment_frequency ?? "monthly") as LoanRow["paymentFrequency"],
      availablePayments: Array.isArray(l.available_payments) ? l.available_payments : [],
      nextDueDate: String(l.next_due_date ?? ""),
      maturityDate: String(l.maturity_date ?? ""),
      originalPrincipal: String(l.original_principal ?? principalRaw),
      startDate: String(l.origination_date ?? ""),
      notes: typeof l.notes === "string" ? l.notes.trim() : "",
    };
  });
}

type AssetsTab = "assets" | "loans" | "fuel" | "payroll" | "sales-tax";

function asList(raw: unknown, key: string): unknown[] {
  if (Array.isArray(raw)) return raw;
  const inner = raw && typeof raw === "object" ? (raw as Record<string, unknown>)[key] : undefined;
  return Array.isArray(inner) ? inner : [];
}

function titleCase(word: string): string {
  return word ? word.charAt(0).toUpperCase() + word.slice(1) : word;
}

export function AssetsLoansTaxView() {
  const {
    activeTenant,
    activeCompany,
    tenants,
    hanaMeta,
    showAllWorkspaces,
    isLiveServerConnected,
    liveAuthenticated,
    authUser,
    setAuthModalOpen,
    inspect,
    navigate,
  } = useAppState();
  const caps = useCapabilities();

  const activeTenantObj = tenants.find((t) => t.slug === activeTenant);
  const activeProfile = normalizeBusinessProfile(activeTenantObj?.business_profile);
  const isAgFarm = activeProfile === "ag_farm";
  const showSalesTax = !(isAgFarm && !showAllWorkspaces);
  const profileCfg = useMemo(
    () => getProfileConfig(activeProfile, { isLive: isLiveServerConnected, hasHanaSandbox: hanaMeta.active }),
    [activeProfile, isLiveServerConnected, hanaMeta.active],
  );
  const keepsFarmRegisters = profileCfg.books.moneyInTabs.includes("farm");
  const pageTitle = getDestinationDisplayLabel("books.assets-tax", "Assets, Loans & Tax", activeProfile);

  const [tab, setTab] = useState<AssetsTab>("assets");
  const [fuelTaxYear, setFuelTaxYear] = useState<number>(() => defaultTaxYear());
  const [expandedAssetIds, setExpandedAssetIds] = useState<Set<string>>(() => new Set());
  const [expandedLoanId, setExpandedLoanId] = useState<string | null>(null);
  const [registerAssetOpen, setRegisterAssetOpen] = useState(false);
  const [runDeprOpen, setRunDeprOpen] = useState(false);
  const [disposeTarget, setDisposeTarget] = useState<DemoFixedAsset | null>(null);
  const [registerLoanOpen, setRegisterLoanOpen] = useState(false);
  const [loanActivityId, setLoanActivityId] = useState<string | null>(null);
  const [recordFuelOpen, setRecordFuelOpen] = useState(false);

  const assetsQuery = useQuery({
    queryKey: ["books-assets", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.assets.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });
  const loansQuery = useQuery({
    queryKey: ["books-loans", activeTenant, activeCompany],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.loans.list", { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });
  const cccLoansQuery = useQuery({
    queryKey: ["ag-ccc-loans", activeTenant],
    queryFn: () => bomcadApi.listAgCccLoans(activeTenant, activeTenantObj?.companies?.[0]),
    enabled: liveAuthenticated && keepsFarmRegisters,
    retry: false,
  });
  const loanPaymentsQuery = useQuery({
    queryKey: ["books-loan-payments", activeTenant, activeCompany, expandedLoanId],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.loans.payments", { company: activeCompany, loan_id: expandedLoanId }),
    enabled: liveAuthenticated && Boolean(expandedLoanId),
    retry: false,
  });
  const loanDrawsQuery = useQuery({
    queryKey: ["books-loan-draws", activeTenant, activeCompany, expandedLoanId],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.loans.draws", { company: activeCompany, loan_id: expandedLoanId }),
    enabled: liveAuthenticated && Boolean(expandedLoanId),
    retry: false,
  });
  const fuelSummaryQuery = useQuery({
    queryKey: ["books-fuel-summary", activeTenant, fuelTaxYear],
    queryFn: () =>
      bomcadApi.booksOp<Record<string, unknown>>(activeTenant, "books.fuel.summary", { year: fuelTaxYear }),
    enabled: liveAuthenticated && profileCfg.showFuelTaxCredit,
    retry: false,
  });
  const fuelListQuery = useQuery({
    queryKey: ["books-fuel-list", activeTenant, fuelTaxYear],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.fuel.list", { year: fuelTaxYear }),
    enabled: liveAuthenticated && profileCfg.showFuelTaxCredit,
    retry: false,
  });

  useQueryErrorToast("fixed assets", assetsQuery.error, liveAuthenticated);
  useQueryErrorToast("loans and lines of credit", loansQuery.error, liveAuthenticated);

  const assets = useMemo<RichFixedAsset[]>(() => {
    if (isLiveServerConnected) return extractLiveAssets(assetsQuery.data) ?? [];
    return DEMO_FIXED_ASSETS.map((a) => ({ ...a, headCount: null, remainingHeadCount: null, cullHistory: [] }));
  }, [assetsQuery.data, isLiveServerConnected]);
  const loans = useMemo<LoanRow[]>(() => {
    if (isLiveServerConnected) return extractLiveLoans(loansQuery.data) ?? [];
    return DEMO_LOANS.map((l) => ({ ...l, notes: "", availablePayments: [], originalPrincipal: l.principalRemaining }));
  }, [loansQuery.data, isLiveServerConnected]);
  const loanActivityTarget = loans.find((loan) => loan.id === loanActivityId);
  const openCccLoans = (asList(cccLoansQuery.data, "loans") as AgCccLoanRecord[]).filter(
    (l) => l.status === "active" || (!l.status && parseDecimal(l.remaining_principal) > 0),
  );
  const loanPayments = asList(loanPaymentsQuery.data, "payments") as LoanPayment[];
  const loanDraws = asList(loanDrawsQuery.data, "draws") as LoanHistoryDraw[];
  const fuelPurchases = asList(fuelListQuery.data, "purchases") as Array<Record<string, unknown>>;
  const fuelSummary = fuelSummaryQuery.data ?? {};

  const openCccLoanInFarmRegisters = () => {
    emitNavHints({ "bomcad.books.moneyInTab": "farm", "bomcad.books.farmRegisterTab": "ccc" });
    navigate("books.money-in");
  };

  const toggleCulls = (id: string) =>
    setExpandedAssetIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  const liveError = liveAuthenticated ? (assetsQuery.error ?? loansQuery.error) : null;
  const tabs: Array<{ id: AssetsTab; label: string }> = [
    { id: "assets", label: isAgFarm ? "Equipment & herd" : "Fixed assets" },
    { id: "loans", label: "Loans" },
    ...(profileCfg.showFuelTaxCredit ? [{ id: "fuel" as const, label: "Fuel tax credit" }] : []),
    { id: "payroll", label: "Payroll" },
    ...(showSalesTax ? [{ id: "sales-tax" as const, label: "Sales tax" }] : []),
  ];
  const assetsBookValue = assets
    .filter((a) => a.status.toLowerCase() !== "disposed")
    .reduce((sum, a) => sum + parseDecimal(a.netBookValue), 0);
  const loansOwed =
    loans.reduce((sum, l) => sum + parseDecimal(l.principalRemaining), 0) +
    openCccLoans.reduce((sum, l) => sum + parseDecimal(l.remaining_principal), 0);

  return (
    <>
      <div className="page-header">
        <div className="page-header-left">
          <h1 className="page-title">{pageTitle}</h1>
        </div>
      </div>

      {isLiveServerConnected && !authUser && (
        <div className="banner banner-warn" data-testid="assets-tax-auth-banner">
          <LogIn size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
          <div style={{ flex: 1 }}>Sign in to see your assets and loans.</div>
          <button type="button" className="btn btn-primary" onClick={() => setAuthModalOpen(true)}>
            Sign in
          </button>
        </div>
      )}

      {liveError && (
        <LoadErrorBanner
          what="assets and loans"
          error={liveError}
          testId="assets-tax-error-banner"
          onRetry={() => {
            void assetsQuery.refetch();
            void loansQuery.refetch();
          }}
        />
      )}

      <div className="subtabs" role="tablist">
        {tabs.map((t) => (
          <button
            key={t.id}
            type="button"
            role="tab"
            aria-selected={tab === t.id}
            className={`subtab${tab === t.id ? " active" : ""}`}
            onClick={() => setTab(t.id)}
            data-testid={`assets-tab-${t.id}`}
          >
            {t.label}
          </button>
        ))}
      </div>

      {tab === "assets" && (
        <section className="card">
          <div className="card-header">
            <h2 className="card-title">{isAgFarm ? "Equipment & breeding herd" : "Fixed assets"}</h2>
            <div className="card-header-side">
              {assets.length > 0 && <span className="cell-muted">{formatMoney(assetsBookValue)} book value</span>}
              {caps.can_post_journal && (
                <>
                  <button type="button" className="btn" onClick={() => setRunDeprOpen(true)} data-testid="run-depreciation-btn">
                    <Play size={12} />
                    <span>Run depreciation</span>
                  </button>
                  <button
                    type="button"
                    className="btn btn-primary"
                    onClick={() => setRegisterAssetOpen(true)}
                    data-testid="register-asset-btn"
                  >
                    <Plus size={13} />
                    <span>Add asset</span>
                  </button>
                </>
              )}
            </div>
          </div>
          {assets.length === 0 ? (
            <div className="card-body cell-muted">
              {liveAuthenticated && assetsQuery.isLoading ? "Loading…" : "No equipment or other fixed assets yet."}
            </div>
          ) : (
            <div className="table-wrap">
              <table className="data-table stack-on-phone">
                <thead>
                  <tr>
                    <th>Asset</th>
                    <th>In service</th>
                    <th>Depreciation method</th>
                    <th className="align-right">Cost</th>
                    <th className="align-right">Depreciation to date</th>
                    <th className="align-right">Book value</th>
                    <th className="align-right" aria-label="Actions" />
                  </tr>
                </thead>
                <tbody>
                  {assets.map((fa) => {
                    const herd = fa.headCount != null && fa.headCount > 0;
                    const culls = fa.cullHistory.length;
                    const expanded = expandedAssetIds.has(fa.id);
                    const methodLabel = formatAssetMacrsLabel(fa.macrsClass, fa.decliningBalancePct);
                    const depreciation = normalizeZero(parseDecimal(fa.accumDepr));
                    const disposed = fa.status.toLowerCase() === "disposed";
                    return (
                      <Fragment key={fa.id}>
                        <tr
                          onClick={() =>
                            inspect({
                              id: fa.id,
                              kind: herd ? "Breeding herd" : "Fixed asset",
                              area: "books",
                              title: fa.name,
                              status: { label: disposed ? "Disposed" : "In service", tone: disposed ? "neutral" : "green" },
                              deepLink: `bomcad://${activeTenant}/books/assets/${fa.id}`,
                              sections: [
                                {
                                  title: "Depreciation",
                                  items: [
                                    { label: "In service", value: formatShortDate(fa.inServiceDate, true) },
                                    { label: "Method", value: methodLabel },
                                    ...(herd
                                      ? [{ label: "Head", value: `${fa.remainingHeadCount ?? fa.headCount} of ${fa.headCount}` }]
                                      : []),
                                    { label: "Cost", value: formatMoney(fa.costBasis), mono: true },
                                    { label: "Section 179 taken", value: formatMoney(fa.sec179Taken), mono: true },
                                    { label: "Depreciation to date (1590)", value: formatMoney(depreciation), mono: true },
                                    { label: "Book value", value: formatMoney(fa.netBookValue), mono: true },
                                  ],
                                },
                              ],
                            })
                          }
                        >
                          <td className="lead-on-phone">
                            <div className="books-lead">
                              <span className="cell-focal">{fa.name}</span>
                              <span className="books-lead-value money">{formatMoney(fa.netBookValue)}</span>
                            </div>
                            {(herd || culls > 0) && (
                              <div className="cell-muted books-lead-detail">
                                {herd && (
                                  <span data-testid={`asset-head-count-${fa.id}`}>
                                    {fa.remainingHeadCount ?? fa.headCount} of {fa.headCount} head
                                  </span>
                                )}
                                {culls > 0 && (
                                  <button
                                    type="button"
                                    className="btn-link"
                                    onClick={(e) => {
                                      e.stopPropagation();
                                      toggleCulls(fa.id);
                                    }}
                                    data-testid={`asset-cull-history-btn-${fa.id}`}
                                  >
                                    {expanded ? <ChevronDown size={11} /> : <ChevronRight size={11} />}
                                    <span>{culls === 1 ? "1 sale or cull" : `${culls} sales or culls`}</span>
                                  </button>
                                )}
                              </div>
                            )}
                          </td>
                          <td className="num hide-on-phone">{formatShortDate(fa.inServiceDate, true)}</td>
                          <td className="hide-on-phone" data-testid={`asset-macrs-label-${fa.id}`}>
                            {methodLabel}
                          </td>
                          <td className="align-right money hide-on-phone">{formatMoney(fa.costBasis)}</td>
                          <td className="align-right money hide-on-phone" data-testid={`asset-accum-depr-${fa.id}`}>
                            {formatMoney(depreciation)}
                          </td>
                          <td className="align-right money hide-on-phone books-strong">{formatMoney(fa.netBookValue)}</td>
                          <td className="align-right row-actions" onClick={(e) => e.stopPropagation()}>
                            {disposed ? (
                              <span className="status-signal neutral">
                                <span className="dot" />
                                <span>Disposed</span>
                              </span>
                            ) : (
                              <RowActionMenu
                                menuLabel={`Actions for ${fa.name}`}
                                primary={{
                                  label: herd ? "Sell or cull" : "Dispose",
                                  disabled: !caps.can_post_journal,
                                  onClick: () => setDisposeTarget(fa),
                                }}
                              />
                            )}
                          </td>
                        </tr>
                        {culls > 0 && expanded && (
                          <tr className="books-detail-row" data-testid={`asset-cull-history-${fa.id}`}>
                            <td colSpan={7}>
                              <table className="data-table stack-on-phone">
                                <thead>
                                  <tr>
                                    <th>Date</th>
                                    <th>Head</th>
                                    <th>Held</th>
                                    <th className="align-right">Proceeds</th>
                                    <th className="align-right">Gain or loss</th>
                                  </tr>
                                </thead>
                                <tbody>
                                  {fa.cullHistory.map((d) => (
                                    <tr key={d.disposal_id}>
                                      <td className="num lead-on-phone">{formatShortDate(d.disposal_date, true)}</td>
                                      <td data-label="Head">
                                        {d.culled_head_count != null ? `${d.culled_head_count} head` : "Whole asset"}
                                      </td>
                                      <td data-label="Held">{d.is_long_term_1231 ? "Long-term (§1231)" : "Short-term"}</td>
                                      <td data-label="Proceeds" className="align-right money">
                                        {formatMoney(d.sale_proceeds)}
                                      </td>
                                      <td
                                        data-label="Gain or loss"
                                        className={`align-right money ${parseDecimal(d.total_gain_loss) < 0 ? "money-neg" : ""}`}
                                      >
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
                  })}
                </tbody>
              </table>
            </div>
          )}
        </section>
      )}

      {tab === "loans" && (
        <section className="card">
          <div className="card-header">
            <h2 className="card-title">
              {keepsFarmRegisters ? "Loans, CCC loans and lines of credit" : "Loans and lines of credit"}
            </h2>
            <div className="card-header-side">
              {loans.length + openCccLoans.length > 0 && (
                <span className="cell-muted">{formatMoney(loansOwed)} owed</span>
              )}
              {caps.can_post_journal && (
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => setRegisterLoanOpen(true)}
                  data-testid="register-loan-btn"
                >
                  <Plus size={13} />
                  <span>Add loan</span>
                </button>
              )}
            </div>
          </div>
          {loans.length === 0 && openCccLoans.length === 0 ? (
            <div className="card-body cell-muted">
              {liveAuthenticated && loansQuery.isLoading ? "Loading…" : "No loans or lines of credit yet."}
            </div>
          ) : (
            <div className="table-wrap">
              <table className="data-table stack-on-phone">
                <thead>
                  <tr>
                    <th>Lender</th>
                    <th className="align-right">Rate</th>
                    <th className="align-right">Payment</th>
                    <th className="align-right">Balance</th>
                    <th className="align-right" aria-label="Actions" />
                  </tr>
                </thead>
                <tbody>
                  {loans.map((l) => {
                    const historyOpen = expandedLoanId === l.id;
                    const pending = l.availablePayments.length;
                    const period = l.kind === "Line of Credit" ? `interest ${frequencyLabel(l)}` : frequencyLabel(l);
                    const openActivity = () => setLoanActivityId(l.id);
                    return (
                      <Fragment key={l.id}>
                        <tr
                          onClick={() =>
                            inspect({
                              id: l.id,
                              kind: l.kind,
                              area: "books",
                              title: l.lender,
                              status: { label: `${l.aprPct}% APR`, tone: "neutral" },
                              deepLink: `bomcad://${activeTenant}/books/loans/${l.id}`,
                              sections: [
                                {
                                  title: "Loan",
                                  items: [
                                    { label: "Kind", value: l.kind },
                                    { label: "Account", value: l.glAccount, mono: true },
                                    ...(l.kind === "Term Loan" ? [{ label: "Borrowed", value: formatMoney(l.originalPrincipal), mono: true }] : []),
                                    { label: "Balance", value: formatMoney(l.principalRemaining), mono: true },
                                    { label: "Scheduled payment", value: `${formatMoney(l.scheduledPayment)} ${period}` },
                                    ...(l.startDate ? [{ label: "Started", value: formatShortDate(l.startDate, true) }] : []),
                                    ...(l.maturityDate ? [{ label: "Ends", value: formatShortDate(l.maturityDate, true) }] : []),
                                    ...(l.nextDueDate ? [{ label: "Next due", value: formatShortDate(l.nextDueDate, true) }] : []),
                                  ],
                                },
                              ],
                            })
                          }
                        >
                          <td className="lead-on-phone">
                            <div className="books-lead">
                              <span className="cell-focal">{l.lender}</span>
                              <span className="books-lead-value money">{formatMoney(l.principalRemaining)}</span>
                            </div>
                            <div className="cell-muted">{[l.kind, l.glAccount, l.notes].filter(Boolean).join(" · ")}</div>
                            {pending > 0 && caps.can_post_journal && (
                              <button className="record-link" type="button" onClick={(e) => { e.stopPropagation(); openActivity(); }}>
                                {pending === 1 ? `Review ${paymentReference(l.availablePayments[0], true)}` : `Review ${pending} checkbook payments`}
                              </button>
                            )}
                          </td>
                          <td data-label="Rate" className="align-right num">{l.aprPct}%</td>
                          <td data-label="Payment" className="align-right money">
                            {formatMoney(l.scheduledPayment)}
                            <span className="cell-muted"> {period}</span>
                          </td>
                          <td className="align-right money hide-on-phone books-strong">{formatMoney(l.principalRemaining)}</td>
                          <td className="align-right row-actions" onClick={(e) => e.stopPropagation()}>
                            <RowActionMenu
                              menuLabel={`Actions for the ${l.lender} loan`}
                              primary={{
                                label: l.kind === "Line of Credit" ? "Pay or draw" : "Record payment",
                                disabled: !caps.can_post_journal,
                                onClick: openActivity,
                              }}
                              secondary={{
                                label: historyOpen ? "Hide history" : "History",
                                onClick: () => setExpandedLoanId(historyOpen ? null : l.id),
                                testId: `loan-history-btn-${l.id}`,
                              }}
                            />
                          </td>
                        </tr>
                        {historyOpen && (
                          <tr className="books-detail-row" data-testid={`loan-history-panel-${l.id}`}>
                            <td colSpan={5}>
                              <div className={l.kind === "Line of Credit" ? "grid-2" : undefined}>
                                <div>
                                  <div className="books-detail-title">Payments</div>
                                  {loanPaymentsQuery.isLoading ? (
                                    <div className="cell-muted">Loading…</div>
                                  ) : loanPaymentsQuery.isError ? (
                                    <LoadErrorBanner what="loan payments" error={loanPaymentsQuery.error} onRetry={() => void loanPaymentsQuery.refetch()} />
                                  ) : loanPayments.length === 0 ? (
                                    <div className="cell-muted">
                                      {pending > 0 ? "No payments linked yet." : "No payments recorded yet."}
                                    </div>
                                  ) : (
                                    <table className="data-table stack-on-phone">
                                      <thead>
                                        <tr>
                                          <th>Date</th>
                                          <th className="align-right">Payment</th>
                                          <th className="align-right">Principal</th>
                                          <th className="align-right">Interest</th>
                                          <th className="align-right">Balance after</th>
                                        </tr>
                                      </thead>
                                      <tbody>
                                        {loanPayments.map((pmt) => (
                                          <tr key={pmt.payment_id}>
                                            <td className="lead-on-phone">
                                              {formatShortDate(pmt.date, true)}
                                              {pmt.checkbook && (
                                                <div className="cell-muted">
                                                  {paymentReference(pmt)} · {pmt.pay_from_account}
                                                  {pmt.checkbook.cleared_on && ` · Cleared ${formatShortDate(pmt.checkbook.cleared_on, true)}`}
                                                </div>
                                              )}
                                            </td>
                                            <td data-label="Payment" className="align-right money">{formatMoney(pmt.total_payment)}</td>
                                            <td data-label="Principal" className="align-right money">{formatMoney(pmt.principal_amount)}</td>
                                            <td data-label="Interest" className="align-right money">{formatMoney(pmt.interest_amount)}</td>
                                            <td data-label="Balance after" className="align-right money">
                                              {formatMoney(pmt.remaining_principal_balance)}
                                            </td>
                                          </tr>
                                        ))}
                                      </tbody>
                                    </table>
                                  )}
                                </div>
                                {l.kind === "Line of Credit" && <div>
                                  <div className="books-detail-title">Draws</div>
                                  {loanDrawsQuery.isLoading ? (
                                    <div className="cell-muted">Loading…</div>
                                  ) : loanDrawsQuery.isError ? (
                                    <LoadErrorBanner what="loan draws" error={loanDrawsQuery.error} onRetry={() => void loanDrawsQuery.refetch()} />
                                  ) : loanDraws.length === 0 ? (
                                    <div className="cell-muted">No draws on this line yet.</div>
                                  ) : (
                                    <table className="data-table stack-on-phone">
                                      <thead>
                                        <tr>
                                          <th>Date</th>
                                          <th>For</th>
                                          <th className="align-right">Draw</th>
                                          <th className="align-right">Balance after</th>
                                        </tr>
                                      </thead>
                                      <tbody>
                                        {loanDraws.map((drw) => (
                                          <tr key={drw.draw_id}>
                                            <td className="num lead-on-phone">{formatShortDate(drw.date, true)}</td>
                                            <td data-label="For">{drw.memo || "—"}</td>
                                            <td data-label="Draw" className="align-right money">{formatMoney(drw.amount)}</td>
                                            <td data-label="Balance after" className="align-right money">
                                              {formatMoney(drw.resulting_principal_balance)}
                                            </td>
                                          </tr>
                                        ))}
                                      </tbody>
                                    </table>
                                  )}
                                </div>}
                              </div>
                            </td>
                          </tr>
                        )}
                      </Fragment>
                    );
                  })}
                  {openCccLoans.map((ccc) => (
                    <tr key={`ccc-${ccc.loan_id}`} onClick={openCccLoanInFarmRegisters} data-testid={`ccc-loan-row-${ccc.loan_id}`}>
                      <td className="lead-on-phone">
                        <div className="books-lead">
                          <span className="cell-focal">Commodity Credit Corporation</span>
                          <span className="books-lead-value money">{formatMoney(ccc.remaining_principal)}</span>
                        </div>
                        <div className="cell-muted">
                          CCC loan · {titleCase(ccc.commodity)} {ccc.crop_year} ·{" "}
                          {parseDecimal(ccc.pledged_bushels).toLocaleString("en-US")} bu pledged · matures{" "}
                          {formatShortDate(ccc.maturity_date, true)}
                        </div>
                      </td>
                      <td data-label="Rate" className="align-right num">{ccc.apr_percent}%</td>
                      <td data-label="Payment" className="align-right cell-muted">At maturity</td>
                      <td className="align-right money hide-on-phone books-strong">{formatMoney(ccc.remaining_principal)}</td>
                      <td className="align-right row-actions" onClick={(e) => e.stopPropagation()}>
                        <RowActionMenu
                          menuLabel="Actions for the CCC loan"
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
          )}
        </section>
      )}

      {tab === "fuel" && profileCfg.showFuelTaxCredit && (
        <section className="card" data-testid="form-4136-fuel-card">
          <div className="card-header">
            <h2 className="card-title">Off-road fuel tax credit</h2>
            <div className="card-header-side">
              <TaxYearSelect
                value={fuelTaxYear}
                onChange={setFuelTaxYear}
                ariaLabel="Fuel tax credit year"
                testId="tax-year-4136-select"
              />
              {caps.can_post_journal && (
                <button type="button" className="btn btn-primary" onClick={() => setRecordFuelOpen(true)} data-testid="record-fuel-btn">
                  <Plus size={13} />
                  <span>Log fuel purchase</span>
                </button>
              )}
            </div>
          </div>
          <dl className="books-figures">
            <div>
              <dt>Undyed off-road diesel, 24.3¢ a gallon</dt>
              <dd className="num">{String(fuelSummary.undyed_off_road_diesel_gallons ?? "0")} gal</dd>
            </div>
            <div>
              <dt>Off-road gasoline, 18.3¢ a gallon</dt>
              <dd className="num">{String(fuelSummary.off_road_gasoline_gallons ?? "0")} gal</dd>
            </div>
            <div>
              <dt>Dyed off-road diesel, bought tax-free</dt>
              <dd className="num">{String(fuelSummary.dyed_off_road_diesel_gallons ?? "0")} gal</dd>
            </div>
            <div className="is-total">
              <dt>Form 4136 credit, estimated</dt>
              <dd className="money">{formatMoney(String(fuelSummary.estimated_form_4136_credit ?? "0.00"))}</dd>
            </div>
          </dl>
          {fuelPurchases.length > 0 && (
            <div className="table-wrap">
              <table className="data-table stack-on-phone">
                <thead>
                  <tr>
                    <th>Date</th>
                    <th>Vendor</th>
                    <th>Fuel</th>
                    <th className="align-right">Gallons</th>
                    <th className="align-right">Cost</th>
                  </tr>
                </thead>
                <tbody>
                  {fuelPurchases.map((fp, idx) => (
                    <tr key={String(fp.purchase_id ?? idx)}>
                      <td className="num" data-label="Date">{formatShortDate(String(fp.date ?? ""), true)}</td>
                      <td className="lead-on-phone">{String(fp.vendor_name ?? "")}</td>
                      <td data-label="Fuel" data-testid={`fuel-kind-label-${String(fp.purchase_id ?? idx)}`}>
                        {formatFuelKind(String(fp.fuel_kind ?? ""))}
                      </td>
                      <td data-label="Gallons" className="align-right num">{String(fp.gallons ?? "0")}</td>
                      <td data-label="Cost" className="align-right money">{formatMoney(String(fp.total_cost ?? "0"))}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>
      )}

      {tab === "payroll" && (
        <PayrollPanel
          isAgFarm={isAgFarm}
          defaultForm={profileCfg.books.payrollForm}
          defaultCostCenter={profileCfg.books.payrollCostCenter}
        />
      )}

      {tab === "sales-tax" && showSalesTax && <SalesTaxPanel />}

      <RegisterFixedAssetModal
        open={registerAssetOpen}
        onClose={() => setRegisterAssetOpen(false)}
        existingAssets={assets}
        isAgFarm={isAgFarm}
      />
      <RunDepreciationModal open={runDeprOpen} onClose={() => setRunDeprOpen(false)} />
      <DisposeAssetModal open={Boolean(disposeTarget)} onClose={() => setDisposeTarget(null)} asset={disposeTarget} />
      <RegisterLoanModal open={registerLoanOpen} onClose={() => setRegisterLoanOpen(false)} onRegistered={setExpandedLoanId} />
      {loanActivityTarget && (
        <LoanActivityModal
          key={`${activeTenant}:${activeCompany}:${loanActivityTarget.id}`}
          onClose={() => setLoanActivityId(null)}
          onSaved={() => setExpandedLoanId(loanActivityTarget.id)}
          loan={loanActivityTarget}
        />
      )}
      <RecordFuelPurchaseModal
        open={recordFuelOpen}
        onClose={() => setRecordFuelOpen(false)}
        defaultFarmingUse={isAgFarm}
      />
    </>
  );
}
