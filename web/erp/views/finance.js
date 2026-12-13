// View 5: Universal Journal (`ACDOCA`), `FB01`/`FB08`, `OB52`, `FAGL_FCV` & Multi-Entity Financials
// Live endpoints:
//   GET  /api/finance/trial-balance?company=
//   GET  /api/finance/statements?company=
//   GET  /api/finance/consolidation?reporting_currency=USD
//   GET  /api/finance/journal?...
//   POST /api/finance/journal
//   POST /api/finance/journal/{id}/reverse
//   GET  /api/finance/periods

import {
  accountLabel,
  esc,
  fmtDate,
  fmtEnum,
  fmtMoney,
  fmtNum,
  fmtPct,
  pick,
  toNum,
} from "../lib/format.js";
import {
  badge,
  banner,
  emptyState,
  errorBanner,
  kpiCard,
  loadingState,
  partLink,
  statusTone,
  tcodeBadge,
} from "../lib/ui.js";

const COMMON_GL_ACCOUNTS = [
  "1100", "1200", "1250", "1300", "1310", "1320", "1330", "1340", "1390", "1410",
  "2100", "2110", "2200", "2220", "2300", "2400",
  "3000", "3100", "3200",
  "4000", "4050", "4100", "4200",
  "5000", "5050", "5100", "5110", "5120", "5200", "5210", "5300",
  "6100", "6110",
];

const DOC_TYPE_OPTIONS = [
  { id: "", label: "All Doc Types" },
  { id: "SA", label: "SA · G/L Manual" },
  { id: "WE", label: "WE · Goods Receipt / STO" },
  { id: "KR", label: "KR · Vendor AP" },
  { id: "DR", label: "DR · Customer AR" },
  { id: "CO", label: "CO · Production / Payroll" },
  { id: "FX", label: "FX · FX Valuation" },
  { id: "REV", label: "REV · FB08 Reversal" },
];

const PERIOD_CHOICES = [
  "2027-01",
  "2026-13",
  "2026-12", "2026-11", "2026-10", "2026-09", "2026-08", "2026-07",
  "2026-06", "2026-05", "2026-04", "2026-03", "2026-02", "2026-01",
];

const DECIMAL_SCALE_DIGITS = 4;
const DECIMAL_SCALE_FACTOR = 10n ** BigInt(DECIMAL_SCALE_DIGITS);

function parseDecimalToScaledBigInt(raw) {
  if (raw === null || raw === undefined || raw === "") return 0n;
  const s = String(raw).trim().replace(/,/g, "");
  if (!s) return 0n;
  const match = s.match(/^([+-]?)(\d+)(?:\.(\d+))?$/);
  if (!match) {
    const n = Number(s);
    if (!Number.isFinite(n)) return 0n;
    return BigInt(Math.round(n * Number(DECIMAL_SCALE_FACTOR)));
  }
  const sign = match[1] === "-" ? -1n : 1n;
  const whole = BigInt(match[2]);
  const fracRaw = match[3] || "";
  const fracPadded = (fracRaw + "0000").slice(0, DECIMAL_SCALE_DIGITS);
  const frac = BigInt(fracPadded);
  return sign * (whole * DECIMAL_SCALE_FACTOR + frac);
}

function formatScaledBigInt(scaled, dp = 2) {
  const neg = scaled < 0n;
  const abs = neg ? -scaled : scaled;
  const shift = DECIMAL_SCALE_DIGITS - dp;
  let rounded = abs;
  if (shift > 0) {
    const div = 10n ** BigInt(shift);
    const half = div / 2n;
    rounded = (abs + half) / div;
  }
  const divOut = 10n ** BigInt(dp);
  const whole = rounded / divOut;
  const frac = dp > 0 ? String(rounded % divOut).padStart(dp, "0") : "";
  return `${neg ? "-" : ""}${whole}${dp > 0 ? `.${frac}` : ""}`;
}

function currencyMinorUnits(ccy) {
  const c = String(ccy || "USD").trim().toUpperCase();
  if (c === "JPY" || c === "KRW" || c === "CLP" || c === "VND") return 0;
  if (c === "KWD" || c === "BHD" || c === "OMR" || c === "JOD" || c === "TND") return 3;
  return 2;
}

/**
 * Computes strictly per-currency Universal Journal totals respecting both
 * visible page scope (`entries`) and full filtered scope (`summary.totals_by_currency`).
 * Never adds amounts across different currencies (USD, EUR, MXN, etc.).
 */
export function computeJournalCurrencyTotals(entries = [], summary = {}, currencyForCompany = () => "USD") {
  const pageMap = new Map();
  let pageLineCount = 0;

  for (const entry of entries || []) {
    const lines = Array.isArray(entry.lines) ? entry.lines : [];
    const fallbackCcy = String(
      entry.functional_currency || lines[0]?.functional_currency || currencyForCompany(entry.company) || "USD",
    ).toUpperCase();

    if (lines.length) {
      for (const l of lines) {
        const ccy = String(l.functional_currency || fallbackCcy).toUpperCase();
        const dr = parseDecimalToScaledBigInt(l.functional_debit ?? l.debit ?? 0);
        const cr = parseDecimalToScaledBigInt(l.functional_credit ?? l.credit ?? 0);
        let slot = pageMap.get(ccy);
        if (!slot) {
          slot = { currency: ccy, dr: 0n, cr: 0n, entryIds: new Set(), lineCount: 0, entriesBalanced: true };
          pageMap.set(ccy, slot);
        }
        slot.dr += dr;
        slot.cr += cr;
        slot.lineCount += 1;
        slot.entryIds.add(entry.id);
        if (entry.balanced === false) slot.entriesBalanced = false;
        pageLineCount += 1;
      }
    } else {
      const dr = parseDecimalToScaledBigInt(entry.total_debit ?? 0);
      const cr = parseDecimalToScaledBigInt(entry.total_credit ?? 0);
      let slot = pageMap.get(fallbackCcy);
      if (!slot) {
        slot = { currency: fallbackCcy, dr: 0n, cr: 0n, entryIds: new Set(), lineCount: 0, entriesBalanced: true };
        pageMap.set(fallbackCcy, slot);
      }
      slot.dr += dr;
      slot.cr += cr;
      slot.entryIds.add(entry.id);
      if (entry.balanced === false) slot.entriesBalanced = false;
    }
  }

  const pageTotals = Array.from(pageMap.values())
    .sort((a, b) => a.currency.localeCompare(b.currency))
    .map((s) => {
      const dp = currencyMinorUnits(s.currency);
      return {
        currency: s.currency,
        total_debit: formatScaledBigInt(s.dr, dp),
        total_credit: formatScaledBigInt(s.cr, dp),
        entry_count: s.entryIds.size,
        line_count: s.lineCount,
        balanced: s.entriesBalanced && s.dr === s.cr,
      };
    });

  const rawFiltered = summary?.totals_by_currency && typeof summary.totals_by_currency === "object"
    ? summary.totals_by_currency
    : null;
  const filteredTotals = rawFiltered
    ? Object.keys(rawFiltered)
        .sort((a, b) => a.localeCompare(b))
        .map((ccy) => {
          const item = rawFiltered[ccy] || {};
          const code = String(ccy).toUpperCase();
          const dp = currencyMinorUnits(code);
          const dr = parseDecimalToScaledBigInt(item.total_debit ?? 0);
          const cr = parseDecimalToScaledBigInt(item.total_credit ?? 0);
          return {
            currency: code,
            total_debit: formatScaledBigInt(dr, dp),
            total_credit: formatScaledBigInt(cr, dp),
            balanced: item.balanced !== false && dr === cr,
          };
        })
    : pageTotals.map((p) => ({
        currency: p.currency,
        total_debit: p.total_debit,
        total_credit: p.total_credit,
        balanced: p.balanced,
      }));

  const returnedCount = Array.isArray(entries) ? entries.length : 0;
  const matchedCount = typeof summary?.entry_count === "number" ? summary.entry_count : returnedCount;
  const isTruncated = Boolean(summary?.truncated) || matchedCount > returnedCount;

  return {
    pageTotals,
    filteredTotals,
    pageLineCount,
    returnedCount,
    matchedCount,
    isTruncated,
    allPageBalanced: pageTotals.every((t) => t.balanced),
    allFilteredBalanced: summary?.balanced !== false && filteredTotals.every((t) => t.balanced),
  };
}

function renderCurrencyKpiValue(totals, field, fallbackCcy = "") {
  if (!totals.length) {
    return {
      value: fallbackCcy ? fmtMoney(0, fallbackCcy) : "0.00",
      valueHtml: "",
    };
  }
  if (totals.length === 1) {
    const t = totals[0];
    return {
      value: fmtMoney(t[field], t.currency),
      valueHtml: "",
    };
  }
  return {
    value: "",
    valueHtml: `
      <div class="kpi-ccy-stack" data-multicurrency-kpi="${esc(field)}">
        ${totals
          .map(
            (t) => `
          <div class="kpi-ccy-row" data-currency="${esc(t.currency)}">
            <span class="kpi-ccy-code mono">${esc(t.currency)}</span>
            <span class="kpi-ccy-amt mono">${esc(fmtMoney(t[field], t.currency))}</span>
          </div>
        `,
          )
          .join("")}
      </div>
    `,
  };
}

function renderAccountMapRows(mapObj, ccy) {
  const entries = Object.entries(mapObj || {}).sort(([a], [b]) => a.localeCompare(b));
  if (!entries.length) {
    return `<tr><td colspan="3" class="muted">No posted balances</td></tr>`;
  }
  return entries
    .map(
      ([code, amt]) => `
      <tr>
        <td class="mono">${esc(code)}</td>
        <td>${esc(accountLabel(code))}</td>
        <td class="num mono">${esc(fmtMoney(amt, ccy))}</td>
      </tr>
    `,
    )
    .join("");
}

function renderIncomeStatementTable(is, ccy) {
  if (!is) return emptyState("No Income Statement data");
  const rows = [
    { section: "Revenue" },
    { label: "4000 · Product Revenue", val: is.product_revenue },
    { label: "4100 · ETO Project Revenue", val: is.eto_project_revenue },
    { label: "4200 · Spare Parts Revenue", val: is.spare_parts_revenue },
    { label: "Other External Revenue", val: is.other_revenue },
    { label: "4050 · Intercompany Revenue", val: is.intercompany_revenue },
    { label: "Total Revenue", val: is.total_revenue, total: true },
    { section: "Cost of Goods Sold & Gross Margin" },
    { label: "5000 · Cost of Goods Sold", val: is.cogs },
    { label: "5050 · Intercompany COGS", val: is.intercompany_cogs },
    { label: "Total COGS", val: is.total_cogs, total: true },
    {
      label: `Gross Margin ${is.gross_margin_pct != null ? `(${fmtPct(is.gross_margin_pct)})` : ""}`,
      val: is.gross_margin,
      total: true,
    },
    { section: "Manufacturing Variances & Operating Expenses" },
    { label: "5100 · Purchase Price Variance", val: is.purchase_price_variance },
    { label: "5110 · Mfg Usage Variance", val: is.mfg_usage_variance },
    { label: "5120 · Scrap / Cycle-Count Variance", val: is.scrap_cycle_variance },
    { label: "5200 · Direct Labor Applied", val: is.direct_labor_applied },
    { label: "5210 · Machine Overhead Applied", val: is.machine_overhead_applied },
    { label: "Total Manufacturing Variances", val: is.total_variances },
    { label: "5300 · Payroll Expense", val: is.payroll_expense },
    { label: "Other Operating Expenses", val: is.other_opex },
    { label: "Total Operating Expenses", val: is.total_opex, total: true },
    { section: "Foreign Exchange & Bottom Line" },
    { label: "6100 · FX Realized Gain / (Loss)", val: is.fx_realized_gain_loss },
    { label: "6110 · FX Unrealized Gain / (Loss)", val: is.fx_unrealized_gain_loss },
    { label: "Net Income", val: is.net_income, total: true },
  ];

  return `
    <div class="table-wrap">
      <table class="data-table">
        <thead>
          <tr><th>Line Item</th><th class="num">Amount (${esc(ccy)})</th></tr>
        </thead>
        <tbody>
          ${rows
            .map((r) => {
              if (r.section) {
                return `<tr class="row-section"><td colspan="2">${esc(r.section)}</td></tr>`;
              }
              return `
                <tr class="${r.total ? "row-total" : ""}">
                  <td>${esc(r.label)}</td>
                  <td class="num mono">${esc(fmtMoney(r.val, ccy))}</td>
                </tr>
              `;
            })
            .join("")}
        </tbody>
      </table>
    </div>
  `;
}

function renderBalanceSheetCard(bs, ccy, { title = "Balance Sheet", extraCta = null } = {}) {
  if (!bs) return emptyState("No Balance Sheet data");
  const balanced = bs.is_balanced !== false;
  const totalLiabEq = toNum(bs.total_liabilities, 0) + toNum(bs.total_equity, 0);
  return `
    <div class="card">
      <div class="card-header">
        <div>
          <h2 class="card-title">${esc(title)}</h2>
          <div class="card-subtitle">As of ${esc(fmtDate(bs.as_of))} · Reporting in ${esc(ccy)}</div>
        </div>
        ${badge(balanced ? "Assets == Liabilities + Equity" : "UNBALANCED", balanced ? "pass" : "danger")}
      </div>
      <div class="card-body-flush">
        <div class="table-wrap">
          <table class="data-table">
            <thead>
              <tr><th>Acct</th><th>Account Name</th><th class="num">Balance (${esc(ccy)})</th></tr>
            </thead>
            <tbody>
              <tr class="row-section"><td colspan="3">Assets</td></tr>
              ${renderAccountMapRows(bs.assets, ccy)}
              <tr class="row-total">
                <td></td><td>Total Assets</td>
                <td class="num mono">${esc(fmtMoney(bs.total_assets, ccy))}</td>
              </tr>

              <tr class="row-section"><td colspan="3">Liabilities &amp; Clearing</td></tr>
              ${renderAccountMapRows(bs.liabilities, ccy)}
              <tr class="row-total">
                <td></td><td>Total Liabilities</td>
                <td class="num mono">${esc(fmtMoney(bs.total_liabilities, ccy))}</td>
              </tr>

              <tr class="row-section"><td colspan="3">Equity</td></tr>
              ${renderAccountMapRows(bs.equity_accounts, ccy)}
              ${bs.prior_unclosed_net_income !== undefined ? `
                <tr>
                  <td class="mono muted">—</td>
                  <td>Prior Unclosed Net Income</td>
                  <td class="num mono">${esc(fmtMoney(bs.prior_unclosed_net_income, ccy))}</td>
                </tr>
              ` : ""}
              <tr>
                <td class="mono muted">—</td>
                <td>Current Period Net Income</td>
                <td class="num mono">${esc(fmtMoney(bs.current_period_net_income, ccy))}</td>
              </tr>
              ${extraCta !== null && extraCta !== undefined ? `
                <tr>
                  <td class="mono">3200</td>
                  <td>Cumulative Translation Adjustment (CTA Total)</td>
                  <td class="num mono">${esc(fmtMoney(extraCta, ccy))}</td>
                </tr>
              ` : ""}
              <tr class="row-total">
                <td></td><td>Total Equity</td>
                <td class="num mono">${esc(fmtMoney(bs.total_equity, ccy))}</td>
              </tr>
              <tr class="row-total">
                <td></td><td>Total Liabilities + Equity</td>
                <td class="num mono">${esc(fmtMoney(totalLiabEq, ccy))}</td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </div>
  `;
}

export async function renderFinance(stage, ctx, isStale) {
  const companyObjs = (ctx.companies || []).map((c) =>
    typeof c === "string"
      ? { code: c, currency: "" }
      : { code: c.code || c.company, currency: c.functional_currency || c.currency || "" },
  ).filter((c) => c.code);

  const entityChoices = companyObjs.length
    ? companyObjs
    : [
        { code: "US01", currency: "USD" },
        { code: "DE01", currency: "EUR" },
        { code: "MX01", currency: "MXN" },
      ];

  let finTopTab = "statements"; // "statements" | "journal" | "periods"
  let activeMode = ctx.entity || "CONSOLIDATED";
  let entitySubTab = "tb";

  // Cached statements payloads
  let cachedCons = null;
  let cachedConsErr = null;
  let cachedTbRes = null;
  let cachedStRes = null;

  // Universal Journal (ACDOCA / FB03 / FB01 / FB08) state
  let journalFilter = {
    company: ctx.entity || "",
    account: "",
    period: "",
    doc_type: "",
    q: "",
  };
  let journalData = null;
  let journalError = null;
  let journalLoading = false;

  let fb01Open = false;
  let fb01Busy = false;
  let fb01Result = null;
  let fb01Error = null;
  let fb01Form = {
    company: ctx.entity || entityChoices[0]?.code || "US01",
    posting_date: "2027-01-05",
    description: "Manual G/L Accrual Adjustment",
    reference: "",
    lines: [
      { account: "5300", debit: "250.00", credit: "", cost_center: "CC-ADMIN", wbs: "", text: "" },
      { account: "1100", debit: "", credit: "250.00", cost_center: "", wbs: "", text: "" },
    ],
  };

  let fb08BusyId = "";
  let fb08Result = null;
  let fb08Error = null;

  // Period Close (OB52) & FX Reval (FAGL_FCV) state
  let periodsCompanyFilter = ctx.entity || "";
  let periodsData = null;
  let periodsError = null;
  let periodsLoading = false;

  function currencyForCompany(code) {
    return entityChoices.find((e) => e.code === code)?.currency || "USD";
  }

  function computeFb01Totals(lines) {
    let drCents = 0;
    let crCents = 0;
    let validLines = 0;
    for (const l of lines || []) {
      const dr = toNum(l.debit, 0);
      const cr = toNum(l.credit, 0);
      if (Number.isFinite(dr) && dr > 0) drCents += Math.round(dr * 100);
      if (Number.isFinite(cr) && cr > 0) crCents += Math.round(cr * 100);
      if (String(l.account || "").trim() && ((dr > 0 && cr <= 0) || (cr > 0 && dr <= 0))) {
        validLines += 1;
      }
    }
    const diffCents = drCents - crCents;
    return {
      dr: drCents / 100,
      cr: crCents / 100,
      diff: diffCents / 100,
      isBalanced: drCents > 0 && diffCents === 0 && validLines >= 2,
    };
  }

  function renderFb01BalanceHtml(lines, ccy) {
    const t = computeFb01Totals(lines);
    const pill = t.isBalanced
      ? badge("Balanced (Δ 0.00) · Ready to Post", "pass")
      : t.dr === 0 && t.cr === 0
        ? badge("Enter Debit & Credit Amounts", "neutral")
        : badge(`Unbalanced · Δ ${fmtMoney(Math.abs(t.diff), ccy)}`, "danger");
    return `
      <div class="row" style="gap: 12px;">
        <span class="mono">Total Dr: <strong>${esc(fmtMoney(t.dr, ccy))}</strong></span>
        <span class="mono">Total Cr: <strong>${esc(fmtMoney(t.cr, ccy))}</strong></span>
        ${pill}
      </div>
    `;
  }

  function renderErrorWithOb52Hint(err, context) {
    const msg = String(err?.message || err || "");
    if (err?.status === 422 && /ob52|closed/i.test(msg)) {
      return banner({
        tone: "warn",
        title: `OB52 Fiscal Period Lock (HTTP 422) — ${context}`,
        message: msg,
      });
    }
    return errorBanner(err, { context });
  }

  async function loadStatements() {
    if (activeMode === "CONSOLIDATED") {
      cachedConsErr = null;
      try {
        const cons = await ctx.api.consolidation("USD");
        if (isStale()) return;
        cachedCons = cons || {};
        renderActiveTopTab();
      } catch (err) {
        if (!isStale()) {
          cachedCons = null;
          cachedConsErr = err;
          renderActiveTopTab();
        }
      }
      return;
    }

    const [tbRes, stRes] = await Promise.allSettled([
      ctx.api.trialBalance(activeMode),
      ctx.api.statements(activeMode),
    ]);
    if (isStale()) return;
    cachedTbRes = tbRes;
    cachedStRes = stRes;
    renderActiveTopTab();
  }

  async function loadJournal() {
    journalLoading = true;
    journalError = null;
    renderActiveTopTab();
    try {
      const data = await ctx.api.financeJournal({
        company: journalFilter.company,
        account: journalFilter.account,
        period: journalFilter.period,
        doc_type: journalFilter.doc_type,
        q: journalFilter.q,
        limit: 150,
      });
      if (isStale()) return;
      journalData = data || { entries: [], summary: {} };
      journalLoading = false;
      renderActiveTopTab();
    } catch (err) {
      if (isStale()) return;
      journalError = err;
      journalLoading = false;
      renderActiveTopTab();
    }
  }

  async function loadPeriods() {
    periodsLoading = true;
    periodsError = null;
    renderActiveTopTab();
    try {
      const data = await ctx.api.financePeriods(
        periodsCompanyFilter ? { company: periodsCompanyFilter } : {},
      );
      if (isStale()) return;
      periodsData = data || {};
      periodsLoading = false;
      renderActiveTopTab();
    } catch (err) {
      if (isStale()) return;
      periodsError = err;
      periodsLoading = false;
      renderActiveTopTab();
    }
  }

  function renderHeader() {
    return `
      <div class="view-header">
        <div>
          <h1 class="view-title">Journal</h1>
          <p class="view-subtitle">Review entries, financial statements and posting periods.</p>
        </div>
        <div class="view-actions">
          ${finTopTab === "statements" ? `
            <div class="segmented" role="tablist" aria-label="Financial reporting scope">
              ${entityChoices.map((e) => `
                <button type="button" class="${activeMode === e.code ? "active" : ""}" data-fin-mode="${esc(e.code)}">
                  ${esc(e.code)}${e.currency ? ` (${esc(e.currency)})` : ""}
                </button>
              `).join("")}
              <button type="button" class="${activeMode === "CONSOLIDATED" ? "active" : ""}" data-fin-mode="CONSOLIDATED">
                Consolidated Group (USD)
              </button>
            </div>
          ` : `
            <div class="row" style="gap: 5px;">
              ${finTopTab === "journal"
                ? `${tcodeBadge("ACDOCA")} ${tcodeBadge("FB03")} ${tcodeBadge("FB01")} ${tcodeBadge("FB08")}`
                : `${tcodeBadge("OB52")} ${tcodeBadge("FAGL_FCV")}`}
            </div>
          `}
        </div>
      </div>

      <div class="tab-bar fin-top-tabs" role="tablist" aria-label="Finance workbench sections">
        <button type="button" class="tab-btn ${finTopTab === "statements" ? "active" : ""}" data-fin-top-tab="statements">
          Statements &amp; Consolidation
        </button>
        <button type="button" class="tab-btn ${finTopTab === "journal" ? "active" : ""}" data-fin-top-tab="journal">
          Universal Journal (ACDOCA / FB03)
        </button>
        <button type="button" class="tab-btn ${finTopTab === "periods" ? "active" : ""}" data-fin-top-tab="periods">
          Period Close (OB52) &amp; FX Reval (FAGL_FCV)
        </button>
      </div>
    `;
  }

  function renderActiveTopTab() {
    if (finTopTab === "journal") {
      renderJournalView();
      return;
    }
    if (finTopTab === "periods") {
      renderPeriodsView();
      return;
    }
    if (activeMode === "CONSOLIDATED") {
      if (cachedConsErr) {
        stage.innerHTML = renderHeader() + errorBanner(cachedConsErr, { context: "Could not load /api/finance/consolidation" });
        wireHeaderEvents();
        return;
      }
      renderConsolidated(cachedCons || {});
      return;
    }
    if (cachedTbRes && cachedStRes) {
      renderEntityStatements(cachedTbRes, cachedStRes);
    } else {
      stage.innerHTML = renderHeader() + loadingState("Loading financial statements…");
      wireHeaderEvents();
    }
  }

  function renderJournalView() {
    const entries = Array.isArray(journalData?.entries) ? journalData.entries : [];
    const summary = journalData?.summary || {};
    const filterCcy = journalFilter.company ? currencyForCompany(journalFilter.company) : "";
    const composerCcy = currencyForCompany(fb01Form.company);
    const ccyTotals = computeJournalCurrencyTotals(entries, summary, currencyForCompany);
    const isBalancedSummary = ccyTotals.allFilteredBalanced && ccyTotals.allPageBalanced;
    const activeKpiTotals = ccyTotals.pageTotals.length ? ccyTotals.pageTotals : ccyTotals.filteredTotals;
    const debitKpi = renderCurrencyKpiValue(activeKpiTotals, "total_debit", filterCcy);
    const creditKpi = renderCurrencyKpiValue(activeKpiTotals, "total_credit", filterCcy);
    const scopeSummaryText = ccyTotals.isTruncated
      ? `Visible page (${ccyTotals.returnedCount} of ${ccyTotals.matchedCount} matched)`
      : filterCcy
        ? `${journalFilter.company} (${filterCcy}) · ${ccyTotals.returnedCount} matched`
        : activeKpiTotals.length > 1
          ? `${activeKpiTotals.length} currencies · never combined`
          : `All filtered entries (${ccyTotals.returnedCount})`;

    const fb01ResultHtml = fb01Error
      ? renderErrorWithOb52Hint(fb01Error, "Post Manual Journal Entry (FB01 / FB50)")
      : fb01Result
        ? `
          <div class="verdict-banner verdict-pass">
            <div>
              <div class="verdict-headline">
                JOURNAL POSTED · ${esc(fb01Result.entry?.id || "JE")} (${esc(fb01Result.entry?.company || fb01Form.company)})
              </div>
              <div style="margin-top: 3px; font-size: 12.5px;">
                Posted on <strong class="mono">${esc(fmtDate(fb01Result.entry?.posting_date))}</strong> ·
                Trial Balance Dr <strong class="mono">${esc(fmtMoney(fb01Result.trial_balance?.total_debits, fb01Result.trial_balance?.functional_currency || composerCcy))}</strong>
                == Cr <strong class="mono">${esc(fmtMoney(fb01Result.trial_balance?.total_credits, fb01Result.trial_balance?.functional_currency || composerCcy))}</strong>
                (Variance <strong class="mono">${esc(fb01Result.trial_balance?.variance ?? "0.00")}</strong>)
              </div>
            </div>
            <div class="row" style="gap: 6px;">
              ${badge(fb01Result.trial_balance?.is_balanced !== false ? "TB Balanced · 0.00" : "Check TB", fb01Result.trial_balance?.is_balanced !== false ? "pass" : "danger")}
              ${fb01Result.events_emitted != null ? badge(`${fb01Result.events_emitted} SSE Event`, "accent") : ""}
            </div>
          </div>
        `
        : "";

    const fb08ResultHtml = fb08Error
      ? renderErrorWithOb52Hint(fb08Error, "Reverse Journal Entry (FB08)")
      : fb08Result
        ? `
          <div class="banner banner-pass" role="status">
            <div>
              <div class="banner-title">FB08 Reversal Posted · <span class="mono">${esc(fb08Result.entry?.id || "REV")}</span> reverses <span class="mono">${esc(fb08Result.reversal_of || "")}</span></div>
              <div>
                Posting Date <strong class="mono">${esc(fmtDate(fb08Result.entry?.posting_date))}</strong> ·
                Trial Balance Variance <strong class="mono">${esc(fb08Result.trial_balance?.variance ?? "0.00")}</strong>
                (${fb08Result.trial_balance?.is_balanced !== false ? "Balanced" : "Check"})
              </div>
            </div>
            ${badge("FB08 Reversed", "pass")}
          </div>
        `
        : "";

    stage.innerHTML = `
      ${renderHeader()}

      <datalist id="fb01-coa-list">
        ${COMMON_GL_ACCOUNTS.map((code) => `<option value="${code}">${code} — ${esc(accountLabel(code))}</option>`).join("")}
      </datalist>

      ${journalError ? errorBanner(journalError, { context: "Could not load /api/finance/journal" }) : ""}

      <div class="kpi-grid">
        ${kpiCard({
          label: ccyTotals.isTruncated ? "ACDOCA Page / Matched" : "ACDOCA Entries Matched",
          value: ccyTotals.isTruncated
            ? `${ccyTotals.returnedCount} / ${ccyTotals.matchedCount}`
            : String(ccyTotals.matchedCount),
          meta: ccyTotals.isTruncated
            ? `${ccyTotals.pageLineCount} visible lines · ${summary.line_count ?? ccyTotals.pageLineCount} filtered lines`
            : `${ccyTotals.pageLineCount || summary.line_count || 0} debit/credit line items`,
          tone: "accent",
        })}
        ${kpiCard({
          label: ccyTotals.isTruncated ? "Page Debits (by Currency)" : "Total Debits",
          value: debitKpi.value,
          valueHtml: debitKpi.valueHtml,
          meta: scopeSummaryText,
          tone: "info",
        })}
        ${kpiCard({
          label: ccyTotals.isTruncated ? "Page Credits (by Currency)" : "Total Credits",
          value: creditKpi.value,
          valueHtml: creditKpi.valueHtml,
          meta: `${summary.distinct_accounts ?? 0} distinct GL accounts · per currency`,
          tone: "info",
        })}
        ${kpiCard({
          label: "GL Balance Proof",
          value: isBalancedSummary ? "Balanced (0.00)" : "Unbalanced",
          meta: isBalancedSummary
            ? `Every currency Dr == Cr (${activeKpiTotals.map((t) => t.currency).join(", ") || filterCcy || "none"})`
            : "Investigate imbalance",
          tone: isBalancedSummary ? "pass" : "danger",
        })}
      </div>

      <!-- Filter Toolbar + Collapsible FB01 / FB50 Composer -->
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Universal Journal Explorer (<code>ACDOCA</code> / <code>FB03</code>)</h2>
            <div class="card-subtitle">Filter live append-only accounting vouchers, post manual <code>FB01</code>/<code>FB50</code> entries, or execute period-safe <code>FB08</code> reversals</div>
          </div>
          <div class="row" style="gap: 6px;">
            <span class="endpoint-pill">GET / POST /api/finance/journal</span>
            <button type="button" class="btn ${fb01Open ? "btn-primary" : "btn-subtle"} btn-sm" id="fb01-toggle-btn">
              ${fb01Open ? "Hide FB01 Composer" : "+ Post Journal Entry (FB01 / FB50)"}
            </button>
          </div>
        </div>

        <div class="card-body stack" style="gap: 12px;">
          <!-- Live Filter Toolbar -->
          <form id="acdoca-filter-form" class="form-grid" style="align-items: end;">
            <div class="field">
              <label for="acdoca-co">Company</label>
              <select id="acdoca-co">
                <option value="">All Companies</option>
                ${entityChoices.map((e) => `
                  <option value="${esc(e.code)}" ${journalFilter.company === e.code ? "selected" : ""}>${esc(e.code)}${e.currency ? ` (${esc(e.currency)})` : ""}</option>
                `).join("")}
              </select>
            </div>
            <div class="field">
              <label for="acdoca-acct">GL Account</label>
              <input type="text" id="acdoca-acct" class="mono" list="fb01-coa-list" value="${esc(journalFilter.account)}" placeholder="e.g. 1300, 2110">
            </div>
            <div class="field">
              <label for="acdoca-period">Fiscal Period</label>
              <select id="acdoca-period" class="mono">
                <option value="">All Periods</option>
                ${PERIOD_CHOICES.map((p) => `<option value="${p}" ${journalFilter.period === p ? "selected" : ""}>${p}</option>`).join("")}
              </select>
            </div>
            <div class="field">
              <label for="acdoca-doctype">Doc Type</label>
              <select id="acdoca-doctype">
                ${DOC_TYPE_OPTIONS.map((d) => `<option value="${d.id}" ${journalFilter.doc_type === d.id ? "selected" : ""}>${esc(d.label)}</option>`).join("")}
              </select>
            </div>
            <div class="field">
              <label for="acdoca-q">Search</label>
              <input type="text" id="acdoca-q" value="${esc(journalFilter.q)}" placeholder="Entry ID, Ref, Memo, WBS, Part…">
            </div>
            <div class="row" style="gap: 6px;">
              <button type="submit" class="btn btn-primary btn-sm" ${journalLoading ? "disabled" : ""}>Apply</button>
              <button type="button" class="btn btn-subtle btn-sm" id="acdoca-reset-btn">Reset</button>
            </div>
          </form>

          <!-- Collapsible FB01 / FB50 Live Journal Entry Composer -->
          <details class="action-disclosure" id="fb01-disclosure" ${fb01Open ? "open" : ""}>
            <summary class="action-disclosure-summary">
              <div class="row" style="gap: 8px;">
                ${tcodeBadge("FB01")} ${tcodeBadge("FB50")}
                <strong>Post Manual G/L Journal Entry (FB01 / FB50)</strong>
                <span class="muted" style="font-size: 11.5px;">Enforces Accountant/Admin RBAC, exact Dr == Cr, and OB52 open periods</span>
              </div>
              <span class="endpoint-pill">POST /api/finance/journal</span>
            </summary>
            <div class="action-disclosure-body stack" style="gap: 10px;">
              <form id="fb01-form" class="stack" style="gap: 10px;">
                <div class="form-grid">
                  <div class="field">
                    <label for="fb01-company">Company</label>
                    <select id="fb01-company">
                      ${entityChoices.map((e) => `
                        <option value="${esc(e.code)}" ${fb01Form.company === e.code ? "selected" : ""}>${esc(e.code)} (${esc(e.currency || "USD")})</option>
                      `).join("")}
                    </select>
                  </div>
                  <div class="field">
                    <label for="fb01-date">
                      <span>Posting Date</span>
                      <span class="field-hint">Open: 2027-01</span>
                    </label>
                    <input type="date" id="fb01-date" class="mono" value="${esc(fb01Form.posting_date)}" required>
                  </div>
                  <div class="field">
                    <label for="fb01-desc">Description</label>
                    <input type="text" id="fb01-desc" value="${esc(fb01Form.description)}" placeholder="Journal entry narration" required>
                  </div>
                  <div class="field">
                    <label for="fb01-ref">Reference (opt.)</label>
                    <input type="text" id="fb01-ref" class="mono" value="${esc(fb01Form.reference)}" placeholder="e.g. ACCR-2027-01">
                  </div>
                </div>

                <div class="stack" style="gap: 6px;">
                  <div class="row-between">
                    <span class="control-label">Journal Line Items (${fb01Form.lines.length})</span>
                    <button type="button" class="btn btn-subtle btn-xs" id="fb01-add-line">+ Add Line</button>
                  </div>
                  <div class="fb01-lines-wrap">
                    <div class="fb01-line-grid fb01-line-head" aria-hidden="true">
                      <span>GL Account</span>
                      <span>Debit (${esc(composerCcy)})</span>
                      <span>Credit (${esc(composerCcy)})</span>
                      <span>Cost Center</span>
                      <span>WBS</span>
                      <span>Line Text</span>
                      <span></span>
                    </div>
                    ${fb01Form.lines.map((l, idx) => `
                      <div class="fb01-line-grid" data-fb01-row="${idx}" role="group" aria-label="Journal line ${idx + 1}">
                        <strong class="fb01-line-number" aria-hidden="true">Line ${idx + 1}</strong>
                        <label><span>Ledger account</span>
                          <input type="text" class="mono" list="fb01-coa-list" data-fb01-field="account" data-idx="${idx}" value="${esc(l.account)}" placeholder="1100" required>
                        </label>
                        <label><span>Debit (${esc(composerCcy)})</span>
                          <input type="number" class="mono" min="0" step="0.01" data-fb01-field="debit" data-idx="${idx}" value="${esc(l.debit)}" placeholder="0.00">
                        </label>
                        <label><span>Credit (${esc(composerCcy)})</span>
                          <input type="number" class="mono" min="0" step="0.01" data-fb01-field="credit" data-idx="${idx}" value="${esc(l.credit)}" placeholder="0.00">
                        </label>
                        <label><span>Cost center</span>
                          <input type="text" class="mono" data-fb01-field="cost_center" data-idx="${idx}" value="${esc(l.cost_center)}" placeholder="CC-...">
                        </label>
                        <label><span>WBS</span>
                          <input type="text" class="mono" data-fb01-field="wbs" data-idx="${idx}" value="${esc(l.wbs)}" placeholder="WBS-...">
                        </label>
                        <label><span>Line text</span>
                          <input type="text" data-fb01-field="text" data-idx="${idx}" value="${esc(l.text)}" placeholder="Optional memo">
                        </label>
                        <button type="button" class="btn btn-subtle btn-xs" data-fb01-del="${idx}" ${fb01Form.lines.length <= 2 ? "disabled" : ""} title="Remove line" aria-label="Remove journal line ${idx + 1}">×</button>
                      </div>
                    `).join("")}
                  </div>
                </div>

                <div class="fb01-balance-bar">
                  <div id="fb01-balance-indicator">
                    ${renderFb01BalanceHtml(fb01Form.lines, composerCcy)}
                  </div>
                  <div class="row" style="gap: 8px;">
                    <span class="muted" style="font-size: 11px;">Tip: try <code>2026-06-15</code> to verify OB52 closed-period <code>422</code> lock</span>
                    <button type="submit" class="btn btn-primary btn-sm" id="fb01-submit-btn" ${fb01Busy ? "disabled" : ""}>
                      ${fb01Busy ? "Posting Journal…" : "Post Journal Entry (FB01)"}
                    </button>
                  </div>
                </div>
              </form>
              <div id="fb01-result-host">${fb01ResultHtml}</div>
            </div>
          </details>

          <div id="fb08-result-host">${fb08ResultHtml}</div>
        </div>

        <!-- Full ACDOCA Debit/Credit Line-Item Table -->
        <div class="card-body-flush">
          ${journalLoading ? loadingState("Querying Universal Journal (ACDOCA)…") : entries.length ? `
            <div class="table-wrap" style="max-height: 540px; overflow-y: auto;">
              <table class="data-table">
                <thead>
                  <tr>
                    <th>Document / Account</th>
                    <th>Company / Period</th>
                    <th>Type / Dimensions</th>
                    <th>Narration / Reference</th>
                    <th class="num">Debit</th>
                    <th class="num">Credit</th>
                    <th>Action</th>
                  </tr>
                </thead>
                <tbody>
                  ${entries.map((entry) => {
                    const entryLines = Array.isArray(entry.lines) ? entry.lines : [];
                    const entryCcy = entryLines[0]?.functional_currency || currencyForCompany(entry.company);
                    const isReversal = entry.event_type === "journal.reversed" || Boolean(entry.reversal_of);
                    const canReverse = !isReversal && !entry.is_reversed;
                    return `
                      <tr class="row-section acdoca-entry-head">
                        <td class="mono">
                          <strong>${esc(entry.id)}</strong>
                          ${entry.reversal_of ? `<span class="muted"> ↺ ${esc(entry.reversal_of)}</span>` : ""}
                        </td>
                        <td class="mono">
                          <strong>${esc(entry.company)}</strong> · ${esc(entry.period || "")}
                          <span class="muted">(${esc(fmtDate(entry.posting_date))})</span>
                        </td>
                        <td>
                          ${badge(entry.doc_type || "SA", isReversal ? "warn" : "info")}
                          ${entry.is_reversed ? badge(`Reversed by ${entry.reversed_by || "FB08"}`, "neutral") : ""}
                          ${isReversal ? badge("FB08 Reversal", "warn") : ""}
                        </td>
                        <td>
                          <span>${esc(entry.description || entry.reference || "—")}</span>
                          <span class="muted mono" style="margin-left: 6px; font-size: 10.5px;">by ${esc(entry.posted_by || "system")}</span>
                        </td>
                        <td class="num mono"><strong>${esc(fmtMoney(entry.total_debit, entryCcy))}</strong></td>
                        <td class="num mono"><strong>${esc(fmtMoney(entry.total_credit, entryCcy))}</strong></td>
                        <td>
                          ${canReverse ? `
                            <button type="button" class="btn btn-danger btn-xs" data-fb08-reverse="${esc(entry.id)}" data-fb08-company="${esc(entry.company)}" ${fb08BusyId === entry.id ? "disabled" : ""}>
                              ${fb08BusyId === entry.id ? "Reversing…" : "Reverse (FB08)"}
                            </button>
                          ` : `<span class="muted mono" style="font-size: 10.5px;">${entry.is_reversed ? "Reversed" : "Reversal"}</span>`}
                        </td>
                      </tr>
                      ${entryLines.map((l) => {
                        const dr = toNum(l.functional_debit ?? l.debit, 0);
                        const cr = toNum(l.functional_credit ?? l.credit, 0);
                        const lCcy = l.functional_currency || entryCcy;
                        const dims = [
                          l.cost_center ? `CC:${esc(l.cost_center)}` : "",
                          l.wbs ? `WBS:${esc(l.wbs)}` : "",
                          l.partner_company ? `IC:${esc(l.partner_company)}` : "",
                          l.part_id ? partLink(l.part_id) : "",
                        ].filter(Boolean).join(" · ");
                        return `
                          <tr class="acdoca-line-row">
                            <td style="padding-left: 24px;">
                              <span class="mono"><strong>${esc(l.account)}</strong></span>
                              <span style="margin-left: 6px;">${esc(l.account_name || accountLabel(l.account))}</span>
                            </td>
                            <td class="mono muted">${esc(l.currency || lCcy)}</td>
                            <td class="mono muted" style="font-size: 11px;">${dims || "—"}</td>
                            <td class="muted">${esc(l.memo || "—")}</td>
                            <td class="num mono">${dr > 0 ? esc(fmtMoney(dr, lCcy)) : "—"}</td>
                            <td class="num mono">${cr > 0 ? esc(fmtMoney(cr, lCcy)) : "—"}</td>
                            <td></td>
                          </tr>
                        `;
                      }).join("")}
                    `;
                  }).join("")}
                  ${ccyTotals.pageTotals.map((t) => `
                    <tr class="row-total acdoca-ccy-total" data-total-scope="page" data-currency="${esc(t.currency)}">
                      <td colspan="4">
                        ${ccyTotals.isTruncated
                          ? `Visible Page Totals (${ccyTotals.returnedCount} of ${ccyTotals.matchedCount} matched) · ${esc(t.currency)} (${t.entry_count} ${t.entry_count === 1 ? "entry" : "entries"} · ${t.line_count} lines)`
                          : `Universal Journal Totals · ${esc(t.currency)} (${t.entry_count} ${t.entry_count === 1 ? "entry" : "entries"} · ${t.line_count} lines)`}
                      </td>
                      <td class="num mono">${esc(fmtMoney(t.total_debit, t.currency))}</td>
                      <td class="num mono">${esc(fmtMoney(t.total_credit, t.currency))}</td>
                      <td>${badge(t.balanced ? `${t.currency} Δ 0.00` : `${t.currency} Unbalanced`, t.balanced ? "pass" : "danger")}</td>
                    </tr>
                  `).join("")}
                  ${ccyTotals.isTruncated ? ccyTotals.filteredTotals.map((t) => `
                    <tr class="row-total acdoca-ccy-total acdoca-filtered-total" data-total-scope="filtered" data-currency="${esc(t.currency)}">
                      <td colspan="4">
                        Filtered Scope Totals (all ${ccyTotals.matchedCount} matched entries) · ${esc(t.currency)}
                      </td>
                      <td class="num mono">${esc(fmtMoney(t.total_debit, t.currency))}</td>
                      <td class="num mono">${esc(fmtMoney(t.total_credit, t.currency))}</td>
                      <td>${badge(t.balanced ? `${t.currency} Δ 0.00` : `${t.currency} Unbalanced`, t.balanced ? "pass" : "danger")}</td>
                    </tr>
                  `).join("") : ""}
                </tbody>
              </table>
            </div>
          ` : emptyState("No ACDOCA journal entries match current filters", "Adjust filters above or post a new manual entry via FB01 / FB50.")}
        </div>
      </div>
    `;

    wireHeaderEvents();
    wireJournalEvents();
  }

  function wireJournalEvents() {
    const fb01Details = stage.querySelector("#fb01-disclosure");
    fb01Details?.addEventListener("toggle", () => {
      fb01Open = Boolean(fb01Details.open);
    });
    stage.querySelector("#fb01-toggle-btn")?.addEventListener("click", () => {
      fb01Open = !fb01Open;
      renderJournalView();
    });

    stage.querySelector("#acdoca-filter-form")?.addEventListener("submit", (ev) => {
      ev.preventDefault();
      journalFilter = {
        company: stage.querySelector("#acdoca-co")?.value || "",
        account: stage.querySelector("#acdoca-acct")?.value?.trim() || "",
        period: stage.querySelector("#acdoca-period")?.value || "",
        doc_type: stage.querySelector("#acdoca-doctype")?.value || "",
        q: stage.querySelector("#acdoca-q")?.value?.trim() || "",
      };
      loadJournal();
    });

    stage.querySelector("#acdoca-reset-btn")?.addEventListener("click", () => {
      journalFilter = { company: "", account: "", period: "", doc_type: "", q: "" };
      loadJournal();
    });

    // Live FB01 composer state sync + instant balance indicator
    const syncFb01Header = () => {
      fb01Form.company = stage.querySelector("#fb01-company")?.value || fb01Form.company;
      fb01Form.posting_date = stage.querySelector("#fb01-date")?.value || fb01Form.posting_date;
      fb01Form.description = stage.querySelector("#fb01-desc")?.value ?? fb01Form.description;
      fb01Form.reference = stage.querySelector("#fb01-ref")?.value ?? fb01Form.reference;
    };

    stage.querySelector("#fb01-company")?.addEventListener("change", () => {
      syncFb01Header();
      renderJournalView();
    });

    stage.querySelectorAll("[data-fb01-field]").forEach((inp) => {
      inp.addEventListener("input", () => {
        const idx = Number(inp.dataset.idx);
        const field = inp.dataset.fb01Field;
        if (!fb01Form.lines[idx]) return;
        fb01Form.lines[idx][field] = inp.value;
        // If user types positive debit, clear credit on same row (and vice-versa) for clean UX
        if (field === "debit" && toNum(inp.value, 0) > 0) {
          fb01Form.lines[idx].credit = "";
          const crInp = stage.querySelector(`[data-fb01-field="credit"][data-idx="${idx}"]`);
          if (crInp) crInp.value = "";
        } else if (field === "credit" && toNum(inp.value, 0) > 0) {
          fb01Form.lines[idx].debit = "";
          const drInp = stage.querySelector(`[data-fb01-field="debit"][data-idx="${idx}"]`);
          if (drInp) drInp.value = "";
        }
        const ind = stage.querySelector("#fb01-balance-indicator");
        if (ind) ind.innerHTML = renderFb01BalanceHtml(fb01Form.lines, currencyForCompany(fb01Form.company));
      });
    });

    stage.querySelector("#fb01-add-line")?.addEventListener("click", () => {
      syncFb01Header();
      fb01Form.lines.push({ account: "", debit: "", credit: "", cost_center: "", wbs: "", text: "" });
      fb01Open = true;
      renderJournalView();
    });

    stage.querySelectorAll("[data-fb01-del]").forEach((btn) => {
      btn.addEventListener("click", () => {
        syncFb01Header();
        const idx = Number(btn.dataset.fb01Del);
        if (fb01Form.lines.length > 2) {
          fb01Form.lines.splice(idx, 1);
          renderJournalView();
        }
      });
    });

    stage.querySelector("#fb01-form")?.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      if (fb01Busy) return;
      syncFb01Header();
      stage.querySelectorAll("[data-fb01-field]").forEach((inp) => {
        const idx = Number(inp.dataset.idx);
        const field = inp.dataset.fb01Field;
        if (fb01Form.lines[idx] && field) {
          fb01Form.lines[idx][field] = inp.value;
        }
      });
      fb01Open = true;
      fb01Busy = true;
      fb01Error = null;
      fb01Result = null;
      renderJournalView();

      try {
        const linesPayload = fb01Form.lines.map((l) => {
          const dr = String(l.debit ?? "").trim();
          const cr = String(l.credit ?? "").trim();
          return {
            account: String(l.account || "").trim(),
            debit: dr && toNum(dr, 0) > 0 ? dr : undefined,
            credit: cr && toNum(cr, 0) > 0 ? cr : undefined,
            cost_center: String(l.cost_center || "").trim() || undefined,
            wbs: String(l.wbs || "").trim() || undefined,
            text: String(l.text || "").trim() || undefined,
          };
        });
        const res = await ctx.api.postFinanceJournal({
          company: fb01Form.company,
          posting_date: fb01Form.posting_date,
          description: fb01Form.description,
          reference: fb01Form.reference.trim() || undefined,
          lines: linesPayload,
        });
        if (isStale()) return;
        fb01Result = res;
        fb01Busy = false;
        ctx.toast(`FB01 Posted ${res?.entry?.id || "Journal"} · TB Δ ${res?.trial_balance?.variance ?? "0.00"}`, "pass");
        ctx.refreshHealth?.();
        await loadJournal();
      } catch (err) {
        if (isStale()) return;
        fb01Error = err;
        fb01Busy = false;
        renderJournalView();
      }
    });

    // Inline FB08 Reversal buttons
    stage.querySelectorAll("[data-fb08-reverse]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        if (fb08BusyId) return;
        const entryId = btn.dataset.fb08Reverse;
        const company = btn.dataset.fb08Company;
        if (!entryId) return;
        fb08BusyId = entryId;
        fb08Error = null;
        fb08Result = null;
        renderJournalView();
        try {
          const res = await ctx.api.reverseFinanceJournal(entryId, {
            company,
            reason: "FB08 Reversal from BOMCAD ERP Workbench",
          });
          if (isStale()) return;
          fb08Result = res;
          fb08BusyId = "";
          ctx.toast(`FB08 Reversed ${entryId} → ${res?.entry?.id || "Reversal"}`, "pass");
          ctx.refreshHealth?.();
          await loadJournal();
        } catch (err) {
          if (isStale()) return;
          fb08Error = err;
          fb08BusyId = "";
          renderJournalView();
        }
      });
    });
  }

  function renderPeriodsView() {
    const data = periodsData || {};
    const columns = Array.isArray(data.period_columns) ? data.period_columns : [];
    const companies = Array.isArray(data.companies) ? data.companies : [];
    const fx = data.fx_revaluation_preview || {};
    const fxEntities = Array.isArray(fx.entities) ? fx.entities : [];
    const openFxItems = Array.isArray(fx.open_foreign_items) ? fx.open_foreign_items : [];
    const repCcy = fx.reporting_currency || "USD";
    const missingFxRates = Array.isArray(fx.missing_fx_rates) ? fx.missing_fx_rates.filter(Boolean) : [];
    const ctaIsNull = fx.total_cta_delta_usd === null;
    const ctaMissing = ctaIsNull || fx.total_cta_delta_usd === undefined;
    const fx6110IsNull = fx.total_unrealized_fx_6110 === null;
    const fx6110Missing = fx6110IsNull || fx.total_unrealized_fx_6110 === undefined;
    const ctaTotalDisplay = ctaIsNull
      ? "Incomplete (FX Missing)"
      : ctaMissing
        ? "—"
        : fmtMoney(fx.total_cta_delta_usd, repCcy, { signed: true });
    const fx6110TotalDisplay = fx6110IsNull
      ? "Incomplete (FX Missing)"
      : fx6110Missing
        ? "—"
        : fmtMoney(fx.total_unrealized_fx_6110, repCcy, { signed: true });

    const fx6110ByCcyEntries = fx.total_unrealized_fx_6110_by_currency
      ? Object.entries(fx.total_unrealized_fx_6110_by_currency).sort(([a], [b]) => a.localeCompare(b))
      : [];
    const fx6110MetaParts = [];
    if (fx6110ByCcyEntries.length) {
      const perCcySummary = fx6110ByCcyEntries
        .map(([c, v]) => (v == null ? `${c}: FX Missing` : `${c} ${fmtMoney(v, c, { signed: true })}`))
        .join(" · ");
      fx6110MetaParts.push(`${openFxItems.length} open items · ${perCcySummary}`);
    } else if (!(fx6110Missing && missingFxRates.length)) {
      fx6110MetaParts.push(`${openFxItems.length} open foreign-currency AP/AR items`);
    }
    if (fx6110Missing && missingFxRates.length) {
      fx6110MetaParts.push(`Missing FX: ${missingFxRates.join(", ")}`);
    }
    const fx6110Meta = fx6110MetaParts.join(" · ");

    stage.innerHTML = `
      ${renderHeader()}

      ${periodsError ? errorBanner(periodsError, { context: "Could not load /api/finance/periods" }) : ""}
      ${!periodsLoading && missingFxRates.length ? banner({
        tone: "warn",
        title: "Incomplete FX Revaluation — Missing Exchange Rates",
        message: `Missing FX rates: ${missingFxRates.join(", ")}. Group totals are marked incomplete until all closing and average rates are loaded.`,
      }) : ""}

      ${periodsLoading ? loadingState("Loading OB52 Period Close Matrix & FAGL_FCV FX Revaluation…") : `
        <div class="kpi-grid">
          ${kpiCard({
            label: "Fiscal Year (OB52)",
            value: String(data.fiscal_year ?? "2026"),
            meta: `As of ${fmtDate(data.as_of)} · ${companies.length} entities`,
            tone: "info",
          })}
          ${kpiCard({
            label: "Next Open Posting Period",
            value: String(data.next_open_period || "2027-01"),
            meta: "Active posting window for FB01 / MIGO / STO",
            tone: "pass",
          })}
          ${kpiCard({
            label: `Total CTA Translation (${fx.cta_account || "3200"})`,
            value: ctaTotalDisplay,
            meta: ctaMissing && missingFxRates.length
              ? `Missing FX: ${missingFxRates.join(", ")}`
              : `IAS 21 / ASC 830 non-mutating preview`,
            tone: ctaMissing ? "warn" : "accent",
          })}
          ${kpiCard({
            label: `Open FX Unrealized (${fx.unrealized_fx_account || "6110"})`,
            value: fx6110TotalDisplay,
            meta: fx6110Meta,
            tone: fx6110Missing || openFxItems.length ? "warn" : "pass",
          })}
        </div>

        <!-- 13-Column OB52 Fiscal Period Calendar Matrix -->
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Fiscal Period Close Calendar Matrix (<code>OB52</code>)</h2>
              <div class="card-subtitle">13-period posting lock status (<code>${esc(columns[0] || "2026-01")}</code> → <code>${esc(columns[columns.length - 1] || "2027-01")}</code>) per entity · Click any period cell to drill into <code>ACDOCA</code></div>
            </div>
            <div class="row" style="gap: 6px;">
              <span class="endpoint-pill">GET /api/finance/periods</span>
              <div class="segmented" role="tablist" aria-label="Filter OB52 company">
                <button type="button" class="${periodsCompanyFilter === "" ? "active" : ""}" data-ob52-co="">All</button>
                ${entityChoices.map((e) => `
                  <button type="button" class="${periodsCompanyFilter === e.code ? "active" : ""}" data-ob52-co="${esc(e.code)}">${esc(e.code)}</button>
                `).join("")}
              </div>
            </div>
          </div>
          <div class="card-body-flush">
            ${companies.length && columns.length ? `
              <div class="table-wrap ob52-matrix-wrap">
                <table class="data-table ob52-matrix">
                  <thead>
                    <tr>
                      <th class="ob52-co-col">Company</th>
                      ${columns.map((col) => `<th class="mono ob52-col-head">${esc(col)}</th>`).join("")}
                    </tr>
                  </thead>
                  <tbody>
                    ${companies.map((coRow) => `
                      <tr>
                        <td class="ob52-co-col">
                          <div class="row" style="gap: 6px;">
                            <strong class="mono">${esc(coRow.company)}</strong>
                            ${badge(coRow.functional_currency, "neutral")}
                          </div>
                          <div class="muted" style="font-size: 10.5px; margin-top: 2px;">
                            ${esc(coRow.closed_count ?? 0)} closed · ${esc(coRow.open_count ?? 0)} open
                          </div>
                        </td>
                        ${(coRow.periods || []).map((cell) => {
                          const st = String(cell.status || "open").toLowerCase();
                          const lockedByP13 = st === "open" && (cell.locked_by_period_13 || cell.posting_allowed === false);
                          const cls = st === "closed" || lockedByP13 ? "ob52-closed" : st === "soft_closed" ? "ob52-soft" : "ob52-open";
                          const label = st === "closed" ? "Closed" : lockedByP13 ? "Locked (P13)" : st === "soft_closed" ? "Soft" : "Open";
                          const title = `${coRow.company} ${cell.period} · ${label} · ${cell.journal_count} JEs · Dr ${cell.total_debit} / Cr ${cell.total_credit}${cell.closed_by ? ` · Closed by ${cell.closed_by}` : ""}`;
                          return `
                            <td class="ob52-cell ${cls}" title="${esc(title)}">
                              <button type="button" class="ob52-cell-btn" data-ob52-drill-co="${esc(coRow.company)}" data-ob52-drill-period="${esc(cell.period)}">
                                <span class="ob52-pill ${cls}">${label}</span>
                                <span class="ob52-count mono">${esc(cell.journal_count ?? 0)} JE</span>
                              </button>
                            </td>
                          `;
                        }).join("")}
                      </tr>
                    `).join("")}
                  </tbody>
                </table>
              </div>
            ` : emptyState("No OB52 fiscal periods returned")}
          </div>
        </div>

        <!-- FAGL_FCV Foreign Currency Revaluation Preview -->
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Foreign Currency Valuation &amp; IAS 21 CTA Preview (<code>FAGL_FCV</code>)</h2>
              <div class="card-subtitle">Non-mutating revaluation preview as of ${esc(fmtDate(fx.as_of || data.as_of))} into reporting currency <code>${esc(repCcy)}</code></div>
            </div>
            <div class="row" style="gap: 6px;">
              ${badge("Non-Mutating Preview", "info")}
              ${badge(`CTA ${fx.cta_account || "3200"} · FX ${fx.unrealized_fx_account || "6110"}`, "accent")}
            </div>
          </div>
          <div class="card-body-flush">
            ${fxEntities.length ? `
              <div class="table-wrap">
                <table class="data-table">
                  <thead>
                    <tr>
                      <th>Company</th>
                      <th>Func Ccy</th>
                      <th class="num">Book Equity (Local)</th>
                      <th class="num">Avg FX</th>
                      <th class="num">Closing FX</th>
                      <th class="num">Book (${esc(repCcy)})</th>
                      <th class="num">Revalued (${esc(repCcy)})</th>
                      <th class="num">Rate Delta (${esc(repCcy)})</th>
                      <th class="num">CTA Adj (3200)</th>
                      <th class="num">Open FX (6110)</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${fxEntities.map((e) => `
                      <tr>
                        <td>
                          <strong class="mono">${esc(e.company)}</strong>
                          <div class="muted" style="font-size: 11px;">${esc(e.legal_name || "")}</div>
                        </td>
                        <td class="mono">${badge(e.functional_currency, "neutral")}</td>
                        <td class="num mono">${esc(fmtMoney(e.book_balance_local, e.functional_currency))}</td>
                        <td class="num mono">${esc(e.average_fx_rate == null ? "—" : fmtNum(e.average_fx_rate, 6))}</td>
                        <td class="num mono">${esc(e.closing_fx_rate == null ? "—" : fmtNum(e.closing_fx_rate, 6))}</td>
                        <td class="num mono">${esc(e.book_usd == null ? "—" : fmtMoney(e.book_usd, repCcy))}</td>
                        <td class="num mono">${esc(e.revalued_usd == null ? "—" : fmtMoney(e.revalued_usd, repCcy))}</td>
                        <td class="num mono ${e.unrealized_delta_usd == null ? "muted" : toNum(e.unrealized_delta_usd, 0) >= 0 ? "text-pass" : "text-danger"}">${esc(e.unrealized_delta_usd == null ? "—" : fmtMoney(e.unrealized_delta_usd, repCcy, { signed: true }))}</td>
                        <td class="num mono">${e.cta_adjustment_3200 == null ? badge("Incomplete (FX Missing)", "warn") : `<strong>${esc(fmtMoney(e.cta_adjustment_3200, repCcy, { signed: true }))}</strong>`}</td>
                        <td class="num mono">${e.open_foreign_unrealized_6110 == null || e.open_foreign_fx_missing ? badge("Incomplete (FX Missing)", "warn") : esc(fmtMoney(e.open_foreign_unrealized_6110, e.functional_currency, { signed: true }))}</td>
                      </tr>
                    `).join("")}
                    <tr class="row-total">
                      <td colspan="8">Total Group CTA Translation Preview (${esc(fx.cta_account || "3200")})</td>
                      <td class="num mono">${esc(ctaTotalDisplay)}</td>
                      <td class="num mono">${esc(fx6110TotalDisplay)}</td>
                    </tr>
                  </tbody>
                </table>
              </div>
            ` : `<div class="card-body muted">No non-${esc(repCcy)} subsidiaries in current scope for FAGL_FCV entity translation.</div>`}
          </div>
        </div>

        <!-- Open Foreign-Currency AP/AR Items (Account 6110) -->
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Open Foreign-Currency AR / AP Revaluation Items (<code>6110</code>)</h2>
              <div class="card-subtitle">Subledger monetary items denominated in a currency other than entity functional currency</div>
            </div>
            ${badge(`${openFxItems.length} Open Item${openFxItems.length === 1 ? "" : "s"}`, openFxItems.length ? "warn" : "pass")}
          </div>
          <div class="card-body-flush">
            ${openFxItems.length ? `
              <div class="table-wrap">
                <table class="data-table">
                  <thead>
                    <tr>
                      <th>Company</th>
                      <th>Subledger</th>
                      <th>Invoice ID</th>
                      <th>Control Acct</th>
                      <th class="num">Open Foreign</th>
                      <th class="num">Book Functional</th>
                      <th class="num">Closing FX</th>
                      <th class="num">Revalued Func</th>
                      <th class="num">Unrealized Δ (6110)</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${openFxItems.map((it) => `
                      <tr>
                        <td class="mono"><strong>${esc(it.company)}</strong></td>
                        <td>${badge(fmtEnum(it.subledger), "info")}</td>
                        <td class="mono">${esc(it.invoice_id)}</td>
                        <td class="mono">${esc(it.control_account)}</td>
                        <td class="num mono">${esc(fmtMoney(it.open_foreign_amount, it.foreign_currency))}</td>
                        <td class="num mono">${esc(fmtMoney(it.book_functional_amount, it.functional_currency))}</td>
                        <td class="num mono">${esc(it.closing_fx_rate == null ? "—" : fmtNum(it.closing_fx_rate, 6))}</td>
                        <td class="num mono">${esc(it.revalued_functional_amount == null ? "—" : fmtMoney(it.revalued_functional_amount, it.functional_currency))}</td>
                        <td class="num mono ${it.unrealized_delta == null ? "muted" : toNum(it.unrealized_delta, 0) >= 0 ? "text-pass" : "text-danger"}">${it.unrealized_delta == null ? badge("Incomplete (FX Missing)", "warn") : `<strong>${esc(fmtMoney(it.unrealized_delta, it.functional_currency, { signed: true }))}</strong>`}</td>
                      </tr>
                    `).join("")}
                  </tbody>
                </table>
              </div>
            ` : `<div class="card-body muted">Zero open foreign-currency AP/AR subledger items requiring Account 6110 revaluation as of ${esc(fmtDate(fx.as_of || data.as_of))}.</div>`}
          </div>
        </div>
      `}
    `;

    wireHeaderEvents();
    stage.querySelectorAll("[data-ob52-co]").forEach((btn) => {
      btn.addEventListener("click", () => {
        periodsCompanyFilter = btn.dataset.ob52Co;
        loadPeriods();
      });
    });
    stage.querySelectorAll("[data-ob52-drill-period]").forEach((btn) => {
      btn.addEventListener("click", () => {
        journalFilter = {
          ...journalFilter,
          company: btn.dataset.ob52DrillCo || "",
          period: btn.dataset.ob52DrillPeriod || "",
        };
        finTopTab = "journal";
        loadJournal();
      });
    });
  }

  function renderConsolidated(cons) {
    const ccy = cons.reporting_currency || "USD";
    const cis = cons.income_statement || {};
    const stmt = cis.statement || cis;
    const bs = cons.balance_sheet || {};
    const entities = cons.entities || [];
    const elims = cons.eliminations || [];
    const unmatched = cons.unmatched_intercompany || [];
    const bsBalanced = bs.is_balanced !== false && Math.abs(toNum(bs.balance_difference, 0)) < 0.005;

    stage.innerHTML = `
      ${renderHeader()}

      <div class="kpi-grid">
        ${kpiCard({
          label: `Group Revenue (${ccy})`,
          value: fmtMoney(stmt.total_revenue, ccy),
          meta: `IC Rev eliminated: ${fmtMoney(cis.intercompany_revenue_eliminated, ccy)}`,
          tone: "accent",
        })}
        ${kpiCard({
          label: `Group Net Income (${ccy})`,
          value: fmtMoney(stmt.net_income, ccy),
          meta: stmt.gross_margin_pct != null ? `Gross Margin ${fmtPct(stmt.gross_margin_pct)}` : `${entities.length} consolidated entities`,
          tone: "pass",
        })}
        ${kpiCard({
          label: `Consolidated Assets`,
          value: fmtMoney(bs.total_assets, ccy),
          meta: bsBalanced ? "Assets == L + E (Δ 0.00)" : `Diff: ${fmtMoney(bs.balance_difference, ccy)}`,
          tone: bsBalanced ? "pass" : "danger",
        })}
        ${kpiCard({
          label: "IC Eliminations & CTA",
          value: `${elims.length} entries`,
          meta: `CTA 3200: ${fmtMoney(bs.cta_total, ccy)} · ${unmatched.length} unmatched`,
          tone: unmatched.length > 0 ? "warn" : "info",
        })}
      </div>

      <!-- Entity Translation Summary -->
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Multi-Entity FX Translation &amp; CTA Summary (IAS 21 / ASC 830)</h2>
            <div class="card-subtitle">Period ${esc(fmtDate(cons.from))} → ${esc(fmtDate(cons.to))} · Reporting Currency ${esc(ccy)}</div>
          </div>
          ${badge(bsBalanced ? "Group Balance Sheet Balanced (0.00)" : "Check Balance", bsBalanced ? "pass" : "danger")}
        </div>
        <div class="card-body-flush">
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>
                  <th>Company</th>
                  <th>Func Ccy</th>
                  <th class="num">Avg FX</th>
                  <th class="num">Closing FX</th>
                  <th class="num">Translated Net Income</th>
                  <th class="num">Translated Assets</th>
                  <th class="num">Translated Liabilities</th>
                  <th class="num">CTA (3200)</th>
                </tr>
              </thead>
              <tbody>
                ${entities.length ? entities.map((e) => `
                  <tr class="clickable" data-fin-jump="${esc(e.company)}">
                    <td class="mono"><strong>${esc(e.company)}</strong></td>
                    <td class="mono">${badge(e.functional_currency, "neutral")}</td>
                    <td class="num mono">${esc(fmtNum(e.average_fx_rate, 4))}</td>
                    <td class="num mono">${esc(fmtNum(e.closing_fx_rate, 4))}</td>
                    <td class="num mono">${esc(fmtMoney(e.translated_net_income, ccy))}</td>
                    <td class="num mono">${esc(fmtMoney(e.translated_assets, ccy))}</td>
                    <td class="num mono">${esc(fmtMoney(e.translated_liabilities, ccy))}</td>
                    <td class="num mono"><strong>${esc(fmtMoney(e.cta_adjustment, ccy))}</strong></td>
                  </tr>
                `).join("") : `<tr><td colspan="8" class="muted">No entity translation rows returned</td></tr>`}
              </tbody>
            </table>
          </div>
        </div>
      </div>

      <!-- Intercompany Eliminations -->
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Automatic Intercompany Eliminations (${elims.length})</h2>
            <div class="card-subtitle">Paired IC AR/AP (<code>1250</code>/<code>2300</code>) and IC Revenue/COGS (<code>4050</code>/<code>5050</code>)</div>
          </div>
          ${badge(`IC AR/AP Eliminated: ${fmtMoney(bs.intercompany_arap_eliminated, ccy)}`, "info")}
        </div>
        <div class="card-body-flush">
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>
                  <th>Category</th>
                  <th>Creditor / Seller</th>
                  <th>Debtor / Buyer</th>
                  <th class="num">Eliminated Amount (${esc(ccy)})</th>
                </tr>
              </thead>
              <tbody>
                ${elims.length ? elims.map((el) => `
                  <tr>
                    <td>${badge(fmtEnum(el.category), "info")}</td>
                    <td class="mono"><strong>${esc(el.creditor_or_seller)}</strong></td>
                    <td class="mono"><strong>${esc(el.debtor_or_buyer)}</strong></td>
                    <td class="num mono"><strong>${esc(fmtMoney(el.eliminated_amount, ccy))}</strong></td>
                  </tr>
                `).join("") : `<tr><td colspan="4" class="muted">No intercompany eliminations posted in period</td></tr>`}
              </tbody>
            </table>
          </div>
        </div>
      </div>

      ${unmatched.length ? `
        <div class="card" style="border-color: var(--warn-border);">
          <div class="card-header">
            <h2 class="card-title">Unmatched Intercompany Residuals (${unmatched.length})</h2>
            ${badge("Timing / FX Residual", "warn")}
          </div>
          <div class="card-body-flush">
            <div class="table-wrap">
              <table class="data-table">
                <thead>
                  <tr><th>Category</th><th>Entity A</th><th>Entity B</th><th class="num">Residual</th><th>Reason</th></tr>
                </thead>
                <tbody>
                  ${unmatched.map((u) => `
                    <tr>
                      <td>${badge(fmtEnum(u.category), "warn")}</td>
                      <td class="mono">${esc(u.creditor_or_seller)} (${esc(fmtMoney(u.creditor_or_seller_amount, ccy))})</td>
                      <td class="mono">${esc(u.debtor_or_buyer || "—")} (${esc(fmtMoney(u.debtor_or_buyer_amount, ccy))})</td>
                      <td class="num mono text-warn"><strong>${esc(fmtMoney(u.residual, ccy))}</strong></td>
                      <td>${esc(u.reason)}</td>
                    </tr>
                  `).join("")}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      ` : ""}

      <div class="grid-2">
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Consolidated Income Statement</h2>
              <div class="card-subtitle">${esc(fmtDate(cis.from || cons.from))} → ${esc(fmtDate(cis.to || cons.to))}</div>
            </div>
            ${badge(ccy, "accent")}
          </div>
          <div class="card-body-flush">${renderIncomeStatementTable(stmt, ccy)}</div>
        </div>

        ${renderBalanceSheetCard(bs, ccy, { title: "Consolidated Balance Sheet", extraCta: bs.cta_total })}
      </div>
    `;

    wireHeaderEvents();
    stage.querySelectorAll("[data-fin-jump]").forEach((row) => {
      row.addEventListener("click", () => {
        activeMode = row.dataset.finJump;
        loadStatements();
      });
    });
  }

  function renderEntityStatements(tbRes, stRes) {
    const tb = tbRes.status === "fulfilled" ? tbRes.value : null;
    const st = stRes.status === "fulfilled" ? stRes.value : null;
    const is = st?.income_statement || null;
    const bs = st?.balance_sheet || null;
    const cf = st?.cash_flow || st?.cash_flow_statement || null;
    const ccy =
      tb?.functional_currency ||
      is?.functional_currency ||
      bs?.functional_currency ||
      entityChoices.find((e) => e.code === activeMode)?.currency ||
      "USD";

    const tbBalanced = tb?.is_balanced !== false;
    const bsBalanced = bs?.is_balanced !== false;
    const cfReconciled = cf?.reconciles_to_gl !== false;

    const renderSubTab = () => {
      if (entitySubTab === "tb") {
        if (tbRes.status === "rejected") return errorBanner(tbRes.reason, { context: "Trial Balance unavailable" });
        if (!tb) return emptyState("No Trial Balance returned");
        const lines = tb.lines || [];
        return `
          <div class="card">
            <div class="card-header">
              <div>
                <h2 class="card-title">Trial Balance — ${esc(tb.company || activeMode)}</h2>
                <div class="card-subtitle">As of ${esc(fmtDate(tb.as_of))} · ${lines.length} active GL accounts</div>
              </div>
              ${badge(tbBalanced ? "Debits == Credits · Balanced" : "UNBALANCED", tbBalanced ? "pass" : "danger")}
            </div>
            <div class="card-body-flush">
              <div class="table-wrap">
                <table class="data-table">
                  <thead>
                    <tr>
                      <th>Account</th>
                      <th>Account Name</th>
                      <th>Type</th>
                      <th class="num">Total Debit</th>
                      <th class="num">Total Credit</th>
                      <th class="num">Net Debit</th>
                      <th class="num">Net Credit</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${lines.map((l) => `
                      <tr>
                        <td class="mono"><strong>${esc(l.account)}</strong></td>
                        <td>${esc(l.name || accountLabel(l.account))}</td>
                        <td>${badge(fmtEnum(l.account_type), "neutral")}</td>
                        <td class="num mono">${esc(fmtMoney(l.total_debit, ccy))}</td>
                        <td class="num mono">${esc(fmtMoney(l.total_credit, ccy))}</td>
                        <td class="num mono">${esc(fmtMoney(l.net_debit, ccy))}</td>
                        <td class="num mono">${esc(fmtMoney(l.net_credit, ccy))}</td>
                      </tr>
                    `).join("")}
                    <tr class="row-total">
                      <td colspan="3">Totals</td>
                      <td class="num mono">${esc(fmtMoney(tb.total_debits, ccy))}</td>
                      <td class="num mono">${esc(fmtMoney(tb.total_credits, ccy))}</td>
                      <td class="num mono">${esc(fmtMoney(tb.total_net_debits, ccy))}</td>
                      <td class="num mono">${esc(fmtMoney(tb.total_net_credits, ccy))}</td>
                    </tr>
                  </tbody>
                </table>
              </div>
            </div>
          </div>
        `;
      }

      if (stRes.status === "rejected") return errorBanner(stRes.reason, { context: "Financial statements unavailable" });

      if (entitySubTab === "pl") {
        return `
          <div class="card">
            <div class="card-header">
              <div>
                <h2 class="card-title">Income Statement (P&amp;L) — ${esc(activeMode)}</h2>
                <div class="card-subtitle">${esc(fmtDate(is?.from))} → ${esc(fmtDate(is?.to))}</div>
              </div>
              ${badge(ccy, "accent")}
            </div>
            <div class="card-body-flush">${renderIncomeStatementTable(is, ccy)}</div>
          </div>
        `;
      }

      if (entitySubTab === "bs") {
        return renderBalanceSheetCard(bs, ccy, { title: `Balance Sheet — ${activeMode}` });
      }

      // Cash flow
      if (!cf) return emptyState("No Cash Flow Statement returned");
      const cfRows = [
        { section: "Operating Activities" },
        { label: "Net Income", val: cf.net_income },
        { label: "Change in Receivables", val: cf.change_in_receivables },
        { label: "Change in Inventory", val: cf.change_in_inventory },
        { label: "Change in Tax Receivable", val: cf.change_in_tax_receivable },
        { label: "Change in Payables", val: cf.change_in_payables },
        { label: "Change in Tax & Other Liabilities", val: cf.change_in_tax_and_other_liabilities },
        { label: "Operating Cash Flow", val: cf.operating_cash_flow, total: true },
        { section: "Investing & Financing Activities" },
        { label: "Investing Cash Flow", val: cf.investing_cash_flow },
        { label: "Financing Cash Flow", val: cf.financing_cash_flow },
        { section: "Cash Reconciliation to GL 1100" },
        { label: "Beginning Cash", val: cf.beginning_cash },
        { label: "Net Change in Cash", val: cf.net_change_in_cash },
        { label: "Ending Cash (Computed)", val: cf.ending_cash, total: true },
        { label: "GL Ending Cash (Account 1100)", val: cf.gl_ending_cash, total: true },
      ];
      return `
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Indirect-Method Cash Flow Statement — ${esc(activeMode)}</h2>
              <div class="card-subtitle">${esc(fmtDate(cf.from))} → ${esc(fmtDate(cf.to))}</div>
            </div>
            ${badge(cfReconciled ? "Reconciles to GL 1100" : "Cash Mismatch", cfReconciled ? "pass" : "danger")}
          </div>
          <div class="card-body-flush">
            <div class="table-wrap">
              <table class="data-table">
                <thead><tr><th>Cash Flow Component</th><th class="num">Amount (${esc(ccy)})</th></tr></thead>
                <tbody>
                  ${cfRows.map((r) => r.section
                    ? `<tr class="row-section"><td colspan="2">${esc(r.section)}</td></tr>`
                    : `<tr class="${r.total ? "row-total" : ""}"><td>${esc(r.label)}</td><td class="num mono">${esc(fmtMoney(r.val, ccy))}</td></tr>`
                  ).join("")}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      `;
    };

    stage.innerHTML = `
      ${renderHeader()}

      <div class="kpi-grid">
        ${kpiCard({
          label: "Trial Balance Proof",
          value: tb ? fmtMoney(tb.total_debits, ccy) : "—",
          meta: tbBalanced ? "Debits == Credits (0.00)" : "Out of balance",
          tone: tbBalanced ? "pass" : "danger",
        })}
        ${kpiCard({
          label: `Total Revenue (${ccy})`,
          value: is ? fmtMoney(is.total_revenue, ccy) : "—",
          meta: is?.gross_margin_pct != null ? `Gross Margin ${fmtPct(is.gross_margin_pct)}` : "Period P&L",
          tone: "accent",
        })}
        ${kpiCard({
          label: `Net Income (${ccy})`,
          value: is ? fmtMoney(is.net_income, ccy) : "—",
          meta: bs ? `Total Assets ${fmtMoney(bs.total_assets, ccy)}` : "",
          tone: toNum(is?.net_income, 0) >= 0 ? "pass" : "warn",
        })}
        ${kpiCard({
          label: "Ending Cash (GL 1100)",
          value: cf ? fmtMoney(cf.gl_ending_cash, ccy) : "—",
          meta: cfReconciled ? "Cash Flow == GL 1100" : "Check reconciliation",
          tone: cfReconciled ? "pass" : "danger",
        })}
      </div>

      <div class="tab-bar">
        <button type="button" class="tab-btn ${entitySubTab === "tb" ? "active" : ""}" data-fin-tab="tb">Trial Balance</button>
        <button type="button" class="tab-btn ${entitySubTab === "pl" ? "active" : ""}" data-fin-tab="pl">Income Statement</button>
        <button type="button" class="tab-btn ${entitySubTab === "bs" ? "active" : ""}" data-fin-tab="bs">Balance Sheet</button>
        <button type="button" class="tab-btn ${entitySubTab === "cf" ? "active" : ""}" data-fin-tab="cf">Cash Flow</button>
      </div>

      <div id="fin-subtab-host">${renderSubTab()}</div>
    `;

    wireHeaderEvents();
    stage.querySelectorAll("[data-fin-tab]").forEach((btn) => {
      btn.addEventListener("click", () => {
        entitySubTab = btn.dataset.finTab;
        renderEntityStatements(tbRes, stRes);
      });
    });
  }

  function wireHeaderEvents() {
    stage.querySelectorAll("[data-fin-top-tab]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const next = btn.dataset.finTopTab;
        if (!next || next === finTopTab) return;
        finTopTab = next;
        if (finTopTab === "journal") {
          if (!journalData && !journalLoading) {
            loadJournal();
          } else {
            renderJournalView();
          }
        } else if (finTopTab === "periods") {
          if (!periodsData && !periodsLoading) {
            loadPeriods();
          } else {
            renderPeriodsView();
          }
        } else {
          renderActiveTopTab();
        }
      });
    });

    stage.querySelectorAll("[data-fin-mode]").forEach((btn) => {
      btn.addEventListener("click", () => {
        activeMode = btn.dataset.finMode;
        loadStatements();
      });
    });
  }

  await loadStatements();
}
