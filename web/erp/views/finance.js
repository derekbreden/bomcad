// View 5: Universal Journal & Multi-Entity Consolidated Financials
// Live endpoints:
//   GET /api/finance/trial-balance?company=
//   GET /api/finance/statements?company=
//   GET /api/finance/consolidation?reporting_currency=USD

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
import { badge, emptyState, errorBanner, kpiCard } from "../lib/ui.js";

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

  let activeMode = ctx.entity || "CONSOLIDATED";
  let entitySubTab = "tb";

  async function loadMode() {
    if (activeMode === "CONSOLIDATED") {
      try {
        const cons = await ctx.api.consolidation("USD");
        if (isStale()) return;
        renderConsolidated(cons || {});
      } catch (err) {
        if (!isStale()) {
          stage.innerHTML = renderHeader() + errorBanner(err, { context: "Could not load /api/finance/consolidation" });
          wireHeaderEvents();
        }
      }
      return;
    }

    const [tbRes, stRes] = await Promise.allSettled([
      ctx.api.trialBalance(activeMode),
      ctx.api.statements(activeMode),
    ]);
    if (isStale()) return;
    renderEntityStatements(tbRes, stRes);
  }

  function renderHeader() {
    return `
      <div class="view-header">
        <div>
          <h1 class="view-title">Universal Journal &amp; Consolidated Financials</h1>
          <p class="view-subtitle">
            Live double-entry General Ledger (<code>ACDOCA</code>), Trial Balance, P&amp;L, Balance Sheet, Cash Flow, and IAS 21 / ASC 830 Group Consolidation
          </p>
        </div>
        <div class="view-actions">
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
        </div>
      </div>
    `;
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
        loadMode();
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
    stage.querySelectorAll("[data-fin-mode]").forEach((btn) => {
      btn.addEventListener("click", () => {
        activeMode = btn.dataset.finMode;
        loadMode();
      });
    });
  }

  await loadMode();
}
