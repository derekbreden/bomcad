// Operations Overview (/api/overview + /api/events + live SSE)

import {
  esc,
  extractCurrency,
  fmtDate,
  fmtEnum,
  fmtMoney,
  fmtNum,
  fmtPct,
  pick,
  toNum,
} from "../lib/format.js";
import { badge, emptyState, errorBanner, kpiCard, loadingState } from "../lib/ui.js";

function normalizeCompanies(overview) {
  const list = pick(overview, "companies", "entities") || [];
  return Array.isArray(list) ? list : Object.values(list);
}

function normalizePlants(overview) {
  const list = pick(overview, "plants") || [];
  return Array.isArray(list) ? list : Object.values(list);
}

function countOf(value) {
  return Array.isArray(value) ? value.length : value;
}

function extractHsm(overview) {
  return pick(overview, "homesodamachine", "hsm_reconciliation", "hsm_reconciliation_opt", "hsm");
}

function sanitizeHardwareReport(value) {
  if (!value || typeof value !== "object") return value;
  if (Array.isArray(value)) return value.map(sanitizeHardwareReport);
  const out = {};
  for (const [k, v] of Object.entries(value)) {
    if (k === "hsm_root" || k === "path") continue;
    out[k] = sanitizeHardwareReport(v);
  }
  return out;
}

function pluralize(count, singular, plural = `${singular}s`) {
  return Number(count) === 1 ? singular : plural;
}

function extractComplianceSummary(overview) {
  const comp = pick(overview, "compliance", "compliance_summary");
  const passed = toNum(
    pick(overview, "compliance_passed", "compliance_valid_count") ??
      pick(comp, "passed", "valid", "valid_count"),
  );
  const total = toNum(
    pick(overview, "compliance_total", "compliance_count") ??
      pick(comp, "total", "total_count", "count"),
  );
  // Treat 0/0 as "no checks recorded" rather than a vacuous 100% pass rate.
  if (Number.isFinite(total) && total === 0) {
    return { passed: Number.isFinite(passed) ? passed : 0, total: 0, rate: NaN };
  }
  const rate = toNum(
    pick(overview, "compliance_pass_rate", "compliance_validation_rate", "compliance_rate") ??
      pick(comp, "pass_rate_pct", "pass_rate", "validation_rate"),
  );
  const computedRate = Number.isFinite(rate)
    ? rate <= 1 && total > 0 && rate > 0
      ? rate * 100
      : rate
    : Number.isFinite(passed) && Number.isFinite(total) && total > 0
      ? (passed / total) * 100
      : NaN;
  return { passed, total, rate: computedRate };
}

function eventMatchesQuery(ev, query) {
  if (!query) return true;
  const fields = [
    ev.seq,
    ev.occurred_at,
    ev.recorded_at,
    ev.company,
    ev.plant,
    ev.aggregate_type,
    ev.aggregate_id,
    ev.event_type,
    ev.actor_id,
    ev.git_commit,
  ];
  if (fields.some((v) => v != null && String(v).toLowerCase().includes(query))) {
    return true;
  }
  if (ev.payload != null) {
    try {
      return JSON.stringify(ev.payload).toLowerCase().includes(query);
    } catch {
      return false;
    }
  }
  return false;
}

export async function renderOverview(stage, ctx, isStale) {
  const [ovRes, evRes] = await Promise.allSettled([
    ctx.api.overview(),
    ctx.api.events({ company: ctx.entity, limit: 40 }),
  ]);

  if (isStale()) return;

  if (ovRes.status === "rejected") {
    stage.innerHTML = `
      <div class="view-header">
        <div><h1 class="view-title">Overview</h1></div>
      </div>
      ${errorBanner(ovRes.reason, { context: "Could not load overview" })}
    `;
    return;
  }

  const ov = ovRes.value || {};
  const rawEvents = evRes.status === "fulfilled" ? evRes.value : [];
  let eventsList = Array.isArray(rawEvents) ? rawEvents : (rawEvents?.events || []);
  let aggFilter = "";
  let searchQuery = "";

  const companies = normalizeCompanies(ov);
  if (companies.length) ctx.setCompanies?.(companies);
  const plants = normalizePlants(ov);
  const companyMap = new Map(companies.map((c) => [c.code || c.company, c]));
  const stockByCompany = new Map(
    (Array.isArray(ov.stock_valuation) ? ov.stock_valuation : []).map((s) => [s.company, s]),
  );

  const ccy =
    pick(ov, "reporting_currency", "consolidation_currency", "currency") ||
    pick(ov.consolidation, "reporting_currency") ||
    "USD";

  const totalEventsRaw = pick(ov, "total_events", "event_count");
  const totalEvents = totalEventsRaw != null ? toNum(totalEventsRaw) : toNum(ctx.health?.event_count);
  const hasTotalEvents = Number.isFinite(totalEvents);

  const stockValuationRaw = pick(ov, "total_stock_valuation", "stock_valuation", "inventory_valuation");
  const stockArray = Array.isArray(stockValuationRaw) ? stockValuationRaw : null;
  const hasStockData = stockArray ? stockArray.length > 0 : stockValuationRaw != null;
  const stockReconciledCount = stockArray
    ? stockArray.filter((s) => s.is_reconciled !== false).length
    : 0;
  const stockTotalPositions = stockArray
    ? stockArray.reduce((n, s) => n + toNum(s.active_positions, 0), 0)
    : 0;
  const allStockReconciled = ov.all_stock_reconciled !== false;
  const stockValuationDisplay = stockArray
    ? (stockArray.length ? `${stockReconciledCount}/${stockArray.length} Reconciled` : "—")
    : (stockValuationRaw != null ? fmtMoney(stockValuationRaw, ccy) : "—");
  const stockValuationMeta = stockArray && stockArray.length
    ? (allStockReconciled
        ? `${fmtNum(stockTotalPositions, 0)} active ${pluralize(stockTotalPositions, "position")} · matched to GL`
        : `${fmtNum(stockTotalPositions, 0)} active ${pluralize(stockTotalPositions, "position")} · check GL variance`)
    : hasStockData
      ? (allStockReconciled ? "Matched to general ledger" : "Check general ledger variance")
      : "No stock positions";

  const consolidatedRevenue =
    pick(ov, "consolidated_revenue", "revenue") ??
    ov.consolidation?.total_revenue ??
    ov.consolidation?.income_statement?.statement?.total_revenue ??
    ov.consolidation?.revenue;
  const consolidatedNetIncome =
    pick(ov, "consolidated_net_income", "net_income") ??
    ov.consolidation?.net_income ??
    ov.consolidation?.income_statement?.statement?.net_income;
  const eliminationsCount =
    pick(ov, "intercompany_eliminations_count", "eliminations_count", "intercompany_eliminations") ??
    ov.consolidation?.eliminations_count ??
    ov.consolidation?.eliminations?.length;
  const unmatchedIntercompany = toNum(ov.consolidation?.unmatched_intercompany_count, 0);
  const consolidationBalanced =
    pick(ov, "consolidation_balanced") ??
    ov.consolidation?.is_balanced ??
    ov.consolidation?.balance_sheet?.is_balanced;

  const mrpExceptionsRaw = countOf(
    pick(ov, "open_mrp_exceptions", "mrp_exceptions_count", "mrp_exceptions") ??
      ov.mrp?.open_exceptions_count ??
      ov.mrp?.exceptions_count,
  );
  const mrpExceptions = mrpExceptionsRaw != null ? toNum(mrpExceptionsRaw) : NaN;
  const mrpShortages = toNum(ov.mrp?.shortage_count);
  const mrpPlannedOrders = toNum(ov.mrp?.planned_orders_count);
  const mrpMeta = (() => {
    if (ov.mrp) {
      const parts = [];
      if (Number.isFinite(mrpShortages)) {
        parts.push(mrpShortages > 0 ? `${fmtNum(mrpShortages, 0)} ${pluralize(mrpShortages, "shortage")}` : "No shortages");
      }
      if (Number.isFinite(mrpPlannedOrders)) {
        parts.push(`${fmtNum(mrpPlannedOrders, 0)} planned ${pluralize(mrpPlannedOrders, "order")}`);
      }
      if (parts.length) return parts.join(" · ");
    }
    return Number.isFinite(mrpExceptions) ? "Shortages and delays" : "No planning run";
  })();

  const sapAnomaliesRaw = countOf(
    pick(ov, "sap_anomalies_detected", "sap_anomalies_count", "sap_anomalies") ??
      ov.sap?.total_anomalies,
  );
  const sapAnomalies = sapAnomaliesRaw != null ? toNum(sapAnomaliesRaw) : NaN;
  const sapRescuePlans = toNum(pick(ov, "sap_rescue_plans_count", "sap_rescue_plans"));
  const sapMeta = Number.isFinite(sapAnomalies)
    ? sapAnomalies === 0
      ? "No discrepancies detected"
      : Number.isFinite(sapRescuePlans) && sapRescuePlans > 0
        ? `${fmtNum(sapRescuePlans, 0)} rescue ${pluralize(sapRescuePlans, "plan")} ready`
        : "S/4HANA, Business One, and CAD"
    : "No audit loaded";

  const etoCount = countOf(pick(ov, "eto_projects_count", "eto_projects"));
  const ecoCount = countOf(pick(ov, "ecos_count", "eco_count", "ecos"));
  const compSummary = extractComplianceSummary(ov);
  const hsm = extractHsm(ov);
  const hasHsm = Boolean(hsm && hsm.available !== false);

  const hsmReport = hasHsm ? (hsm.report || hsm) : null;
  const hsmDiscrepancies = hsmReport
    ? (Array.isArray(hsmReport.discrepancies)
        ? hsmReport.discrepancies.length
        : toNum(pick(hsmReport, "discrepancies_count", "discrepancies"), 0))
    : 0;
  const hsmHasMetrics = Boolean(
    hsmReport && (hsmReport.parts_total != null || hsmReport.purchase_spend_computed != null || hsmReport.purchase_spend != null),
  );
  const hsmClean = hsmReport
    ? (hsmReport.is_clean !== undefined && hsmReport.is_clean !== null
        ? Boolean(hsmReport.is_clean)
        : hsmDiscrepancies === 0)
    : true;

  const hasOperationsData = Boolean(
    companies.length > 0 ||
    plants.length > 0 ||
    hasStockData ||
    consolidatedRevenue != null ||
    consolidatedNetIncome != null ||
    ov.mrp != null ||
    (hasTotalEvents && totalEvents > 0) ||
    eventsList.length > 0 ||
    toNum(etoCount, 0) > 0 ||
    toNum(ecoCount, 0) > 0 ||
    toNum(sapAnomalies, 0) > 0 ||
    (Number.isFinite(compSummary.total) && compSummary.total > 0),
  );
  const isEmptyWorkspace = !hasOperationsData && !hasHsm;

  const attentionItems = [];
  if (consolidationBalanced === false) {
    attentionItems.push({
      tone: "danger",
      badgeText: "Attention",
      title: "Balance sheet out of balance",
      detail: `Review consolidated entries in ${ccy}.`,
      route: "finance",
      actionLabel: "Journal",
    });
  }
  if (hasStockData && !allStockReconciled) {
    const unreconciledCount = stockArray
      ? stockArray.filter((s) => s.is_reconciled === false).length
      : 1;
    attentionItems.push({
      tone: "danger",
      badgeText: "Attention",
      title: "Inventory variance against general ledger",
      detail: stockArray
        ? `${fmtNum(unreconciledCount, 0)} of ${fmtNum(stockArray.length, 0)} ${pluralize(stockArray.length, "company", "companies")} need reconciliation.`
        : "Subledger balance differs from the general ledger.",
      route: "ledger",
      actionLabel: "Inventory",
    });
  }
  if (unmatchedIntercompany > 0) {
    attentionItems.push({
      tone: "warn",
      badgeText: "Review",
      title: `${fmtNum(unmatchedIntercompany, 0)} unmatched intercompany ${pluralize(unmatchedIntercompany, "balance")}`,
      detail: "Inspect intercompany eliminations before closing the period.",
      route: "finance",
      actionLabel: "Journal",
    });
  }
  if (Number.isFinite(sapAnomalies) && sapAnomalies > 0) {
    attentionItems.push({
      tone: "danger",
      badgeText: "Attention",
      title: `${fmtNum(sapAnomalies, 0)} SAP ${pluralize(sapAnomalies, "discrepancy", "discrepancies")}`,
      detail: Number.isFinite(sapRescuePlans) && sapRescuePlans > 0
        ? `${fmtNum(sapRescuePlans, 0)} rescue ${pluralize(sapRescuePlans, "plan")} ready across S/4HANA, Business One, and CAD.`
        : "Detected across S/4HANA, Business One, and CAD.",
      route: "sap-atp",
      actionLabel: "Sales & availability",
    });
  }
  if (Number.isFinite(mrpExceptions) && mrpExceptions > 0) {
    const detailParts = [];
    if (Number.isFinite(mrpShortages) && mrpShortages > 0) {
      detailParts.push(`${fmtNum(mrpShortages, 0)} ${pluralize(mrpShortages, "shortage")}`);
    }
    if (Number.isFinite(mrpPlannedOrders) && mrpPlannedOrders > 0) {
      detailParts.push(`${fmtNum(mrpPlannedOrders, 0)} planned ${pluralize(mrpPlannedOrders, "order")}`);
    }
    if (ov.mrp?.planning_date) {
      detailParts.push(`planning date ${fmtDate(ov.mrp.planning_date)}`);
    }
    attentionItems.push({
      tone: "warn",
      badgeText: "Review",
      title: `${fmtNum(mrpExceptions, 0)} planning ${pluralize(mrpExceptions, "exception")}`,
      detail: detailParts.length ? `${detailParts.join(" · ")}.` : "Review shortages and schedule delays.",
      route: "mrp",
      actionLabel: "Planning",
    });
  }
  if (Number.isFinite(compSummary.total) && compSummary.total > 0 && Number.isFinite(compSummary.passed) && compSummary.passed < compSummary.total) {
    const failed = compSummary.total - compSummary.passed;
    attentionItems.push({
      tone: "warn",
      badgeText: "Review",
      title: `${fmtNum(failed, 0)} compliance ${pluralize(failed, "document")} failed validation`,
      detail: `${fmtNum(compSummary.passed, 0)} of ${fmtNum(compSummary.total, 0)} documents passed.`,
      route: "compliance",
      actionLabel: "Compliance",
    });
  }
  if (hasHsm && hsmHasMetrics && !hsmClean) {
    attentionItems.push({
      tone: "danger",
      badgeText: "Attention",
      title: `${fmtNum(hsmDiscrepancies || 1, 0)} hardware ledger ${pluralize(hsmDiscrepancies || 1, "discrepancy", "discrepancies")}`,
      detail: "Read-only reconciliation reported a mismatch against the hardware ledger.",
      route: "ledger",
      actionLabel: "Inventory",
    });
  }

  const getFilteredEvents = () => {
    const q = searchQuery.trim().toLowerCase();
    return eventsList.filter((ev) => {
      if (aggFilter && String(ev.aggregate_type || "").toLowerCase() !== aggFilter) {
        return false;
      }
      return eventMatchesQuery(ev, q);
    });
  };

  const renderEventsSummary = (filteredCount) => {
    const scopeLabel = ctx.entity ? `${ctx.entity}` : "All companies";
    if (!eventsList.length) {
      return `${scopeLabel} · 0 events`;
    }
    if (aggFilter || searchQuery.trim()) {
      return `${scopeLabel} · ${fmtNum(filteredCount, 0)} of ${fmtNum(eventsList.length, 0)} shown`;
    }
    return `${scopeLabel} · ${fmtNum(eventsList.length, 0)} ${pluralize(eventsList.length, "event")}`;
  };

  const renderEventsTable = () => {
    const filtered = getFilteredEvents();
    if (!eventsList.length) {
      if (ctx.entity) {
        return emptyState(
          `No events for ${ctx.entity}`,
          "Choose All companies or another company in the filter above to inspect other workspace events.",
        );
      }
      return emptyState(
        "No events recorded yet",
        "Operational activity appears here as transactions are posted to this workspace.",
      );
    }
    if (!filtered.length) {
      return `
        <div class="empty-state">
          <strong>No matching events</strong>
          <div>Try clearing the record type or search filter to see all ${fmtNum(eventsList.length, 0)} loaded ${pluralize(eventsList.length, "event")}.</div>
          <button type="button" class="btn btn-subtle btn-sm" id="ov-clear-event-filters">Clear filters</button>
        </div>
      `;
    }
    const showCommit = filtered.some((e) => Boolean(e.git_commit));
    return `
      <div class="table-wrap" style="max-height: 380px; overflow-y: auto;">
        <table class="data-table" aria-label="Event history">
          <thead>
            <tr>
              <th>Seq</th>
              <th>Occurred</th>
              <th>Company / plant</th>
              <th>Record</th>
              <th>Event</th>
              <th>Actor</th>
              ${showCommit ? "<th>Commit</th>" : ""}
            </tr>
          </thead>
          <tbody>
            ${filtered.slice(0, 60).map((ev, idx) => `
              <tr class="clickable" data-ev-idx="${idx}">
                <td class="mono muted">${ev.seq != null ? esc(ev.seq) : "—"}</td>
                <td class="mono">${esc(fmtDate(ev.occurred_at || ev.recorded_at))}</td>
                <td class="mono">${esc(ev.company || "—")}${ev.plant ? ` / ${esc(ev.plant)}` : ""}</td>
                <td>${badge(fmtEnum(ev.aggregate_type || "event"), "neutral")} <span class="mono">${esc(ev.aggregate_id || "")}</span></td>
                <td><span class="badge badge-accent mono">${esc(ev.event_type || "—")}</span></td>
                <td class="mono muted">${esc(ev.actor_id || "—")}</td>
                ${showCommit ? `<td class="mono muted">${ev.git_commit ? esc(String(ev.git_commit).slice(0, 8)) : "—"}</td>` : ""}
              </tr>
            `).join("")}
          </tbody>
        </table>
      </div>
    `;
  };

  const renderAttentionSection = () => {
    if (!attentionItems.length) return "";
    return `
      <section class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Needs attention</h2>
          </div>
          ${badge(`${attentionItems.length} ${pluralize(attentionItems.length, "item")}`, attentionItems.some((i) => i.tone === "danger") ? "danger" : "warn")}
        </div>
        <div class="card-body-flush">
          <div class="table-wrap">
            <table class="data-table" aria-label="Items needing attention">
              <tbody>
                ${attentionItems.map((item) => `
                  <tr class="clickable" data-row-nav="${esc(item.route)}">
                    <td style="width: 1%; white-space: nowrap;">${badge(item.badgeText, item.tone)}</td>
                    <td>
                      <strong>${esc(item.title)}</strong>
                      <div class="card-subtitle">${esc(item.detail)}</div>
                    </td>
                    <td class="num" style="width: 1%; white-space: nowrap;">
                      <button type="button" class="btn btn-subtle btn-xs" data-nav="${esc(item.route)}">${esc(item.actionLabel)}</button>
                    </td>
                  </tr>
                `).join("")}
              </tbody>
            </table>
          </div>
        </div>
      </section>
    `;
  };

  const renderPlants = () => {
    const items = plants.length
      ? plants
      : companies.map((c) => ({
          id: c.code,
          company: c.code,
          name: c.legal_name,
          country_iso2: c.country_iso2,
        }));

    if (!items.length) return "";

    const rows = items.map((p) => {
      const co = companyMap.get(p.company) || {};
      const stock = stockByCompany.get(p.company);
      const currency = pick(p, "functional_currency", "currency") || co.functional_currency || ccy;
      const value = stock?.total_inventory_value ?? pick(p, "stock_valuation", "inventory_value") ?? pick(co, "stock_valuation", "inventory_value");
      return {
        id: p.id || p.plant || p.company,
        location: [p.city, p.country_iso2 || co.country_iso2].filter(Boolean).join(", "),
        name: p.name || co.legal_name,
        company: p.company || co.code,
        taxId: co.tax_id,
        system: fmtEnum(pick(p, "erp_origin", "origin") || co.erp_origin || "native"),
        currency: extractCurrency(value, currency),
        value,
        positions: stock?.active_positions,
        reconciled: stock?.is_reconciled,
        variance: stock?.variance,
        orders: countOf(pick(p, "open_orders", "open_work_orders", "work_orders_count")),
        exceptions: countOf(pick(p, "mrp_exceptions", "exceptions_count")),
      };
    });
    const showOrders = rows.some((row) => row.orders != null);
    const showExceptions = rows.some((row) => row.exceptions != null);
    return `
      <section class="card">
        <div class="card-header">
          <h2 class="card-title">${plants.length ? "Plants" : "Companies"}</h2>
          <div class="row">
            <button type="button" class="btn btn-subtle btn-sm" data-nav="mrp">Planning</button>
            <button type="button" class="btn btn-subtle btn-sm" data-nav="ledger">Inventory</button>
            <button type="button" class="btn btn-subtle btn-sm" data-nav="finance">Journal</button>
          </div>
        </div>
        <div class="table-wrap">
          <table class="data-table plant-table" aria-label="Plants and company inventory">
            <thead><tr>
              <th scope="col">${plants.length ? "Plant" : "Company"}</th>
              <th scope="col">Legal entity</th>
              <th scope="col">System</th>
              ${showOrders ? '<th class="num" scope="col">Open orders</th>' : ""}
              ${showExceptions ? '<th class="num" scope="col">Planning exceptions</th>' : ""}
              <th class="num" scope="col">Active positions</th>
              <th class="num" scope="col">Company inventory</th>
              <th scope="col">General ledger</th>
            </tr></thead>
            <tbody>
              ${rows.map((row) => {
                const valueText = row.value != null
                  ? `${fmtNum(row.value, row.currency === "JPY" ? 0 : 2)}${row.currency ? ` ${row.currency}` : ""}`
                  : "—";
                const glCell = row.reconciled == null
                  ? "—"
                  : row.reconciled
                    ? badge("Matched", "pass")
                    : `<span title="${esc(row.variance != null ? `GL variance: ${fmtMoney(row.variance, row.currency)}` : "Subledger variance")}">${badge("Variance", "danger")}</span>`;
                return `
                  <tr>
                    <td>
                      <strong>${esc(row.location || row.id)}</strong>${row.location ? ` <span class="mono muted">${esc(row.id)}</span>` : ""}
                      ${row.name ? `<div class="card-subtitle">${esc(row.name)}</div>` : ""}
                    </td>
                    <td data-label="Legal entity" class="mono"><div>${esc(row.company || "—")}${row.taxId ? `<div class="card-subtitle">${esc(row.taxId)}</div>` : ""}</div></td>
                    <td data-label="System">${esc(row.system)}</td>
                    ${showOrders ? `<td data-label="Open orders" class="num">${esc(row.orders ?? "—")}</td>` : ""}
                    ${showExceptions ? `<td data-label="Planning exceptions" class="num">${row.exceptions == null ? "—" : badge(String(row.exceptions), Number(row.exceptions) > 0 ? "warn" : "pass")}</td>` : ""}
                    <td data-label="Active positions" class="num">${esc(row.positions ?? "—")}</td>
                    <td data-label="Company inventory" class="num">${esc(valueText)}</td>
                    <td data-label="General ledger">${glCell}</td>
                  </tr>
                `;
              }).join("")}
            </tbody>
          </table>
        </div>
      </section>
    `;
  };

  const renderHsmCard = () => {
    if (!hasHsm || !hsmReport) return "";

    const spendVal = hsmReport.purchase_spend_computed || hsmReport.purchase_spend;
    const hsmCards = hsmHasMetrics
      ? [
          kpiCard({
            label: "Catalog parts",
            value: hsmReport.parts_total != null ? fmtNum(hsmReport.parts_total, 0) : "—",
            meta: hsmReport.bom_edges != null
              ? `${fmtNum(hsmReport.bom_edges, 0)} BOM links · depth ${hsmReport.bom_max_depth ?? "—"}`
              : "Hardware catalog",
          }),
          kpiCard({
            label: "Verified spend",
            value: spendVal ? fmtMoney(spendVal, "USD") : "—",
            meta: hsmReport.purchase_spend_delta
              ? `Delta ${fmtMoney(hsmReport.purchase_spend_delta, "USD")}`
              : "Exact-cent reconciliation",
            tone: "pass",
          }),
          hsmReport.stock_resources_total != null
            ? kpiCard({
                label: "Stock resources",
                value: fmtNum(hsmReport.stock_resources_total, 0),
                meta: `${fmtNum(hsmReport.stock_events_total, 0)} stock events`,
              })
            : "",
          hsmReport.events_ingested != null
            ? kpiCard({
                label: "Ingested events",
                value: fmtNum(hsmReport.events_ingested, 0),
                meta: "Read-only ledger",
                tone: "accent",
              })
            : "",
          hsmReport.fitted_checks_total != null
            ? kpiCard({
                label: "Fit checks",
                value: fmtNum(hsmReport.fitted_checks_total, 0),
                meta: `${hsmReport.fitted_unique_materials ?? "—"} materials verified`,
                tone: "info",
              })
            : "",
        ].filter(Boolean)
      : [];

    return `
      <section class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Hardware ledger</h2>
            <div class="card-subtitle">Read-only hardware catalog and spend reconciliation.</div>
          </div>
          <div class="row">
            ${hsmHasMetrics
              ? badge(hsmClean ? "0 discrepancies" : `${fmtNum(hsmDiscrepancies, 0)} ${pluralize(hsmDiscrepancies, "discrepancy", "discrepancies")}`, hsmClean ? "pass" : "danger")
              : badge("Ready to scan", "info")}
            <button type="button" class="btn btn-subtle btn-sm" id="ov-hsm-inspect">Inspect JSON</button>
            <button type="button" class="btn btn-subtle btn-sm" data-nav="ledger">${hsmHasMetrics ? "Inspect details" : "Run scan"}</button>
          </div>
        </div>
        <div class="card-body">
          ${hsmHasMetrics ? `
            <div class="kpi-grid${hsmCards.length === 5 ? " kpi-grid-5" : hsmCards.length === 3 ? " kpi-grid-3" : ""}">
              ${hsmCards.join("")}
            </div>
          ` : `
            <p class="muted" style="margin: 0;">
              A hardware repository is available for this workspace. Open Inventory to run a read-only reconciliation of parts, purchase spend, and clearance checks.
            </p>
          `}
        </div>
      </section>
    `;
  };

  const renderEmptyWorkspaceCard = () => `
    <section class="card">
      <div class="card-body">
        <div class="empty-state">
          <strong>No operational records in this workspace</strong>
          <div>Companies, plants, inventory balances, and financial totals appear here once operational activity is recorded.</div>
          <div class="row" style="justify-content: center; margin-top: 4px;">
            <button type="button" class="btn btn-primary btn-sm" data-nav="books">Open Books</button>
            <button type="button" class="btn btn-subtle btn-sm" data-nav="configurator">Configure a quote</button>
            <button type="button" class="btn btn-subtle btn-sm" data-nav="ledger">Inventory</button>
            <button type="button" class="btn btn-subtle btn-sm" data-nav="finance">Journal</button>
          </div>
        </div>
      </div>
    </section>
  `;

  const scopeParts = [];
  if (companies.length) scopeParts.push(`${fmtNum(companies.length, 0)} ${pluralize(companies.length, "company", "companies")}`);
  if (plants.length) scopeParts.push(`${fmtNum(plants.length, 0)} ${pluralize(plants.length, "plant")}`);
  if (hasOperationsData && ov.fiscal_year) scopeParts.push(`FY ${ov.fiscal_year}`);
  const headerSubtitle = scopeParts.length ? `<p class="view-subtitle">${esc(scopeParts.join(" · "))}</p>` : "";

  const aggTypes = [...new Set(eventsList.map((e) => String(e.aggregate_type || "").toLowerCase()).filter(Boolean))].sort();
  const initialFilteredCount = getFilteredEvents().length;

  const eventScopeSubtitle = "These filters apply to event history. Select a row to inspect the event.";

  const metricsHtml = hasOperationsData
    ? `
      <div class="overview-metrics">
        ${kpiCard({
          label: "Revenue",
          value: consolidatedRevenue != null ? fmtMoney(consolidatedRevenue, ccy) : "—",
          meta: eliminationsCount != null
            ? `${fmtNum(eliminationsCount, 0)} intercompany ${pluralize(eliminationsCount, "elimination")}`
            : consolidatedRevenue != null ? "Group total" : "Not in current scope",
          tone: consolidatedRevenue != null ? "accent" : "",
        })}
        ${kpiCard({
          label: "Net income",
          value: consolidatedNetIncome != null ? fmtMoney(consolidatedNetIncome, ccy) : "—",
          meta: consolidationBalanced === true
            ? "Balance sheet balanced"
            : consolidationBalanced === false
              ? "Balance sheet out of balance"
              : consolidatedNetIncome != null ? `Reporting currency ${ccy}` : "Not in current scope",
          tone: consolidationBalanced === false ? "danger" : "",
        })}
        ${kpiCard({
          label: "Inventory",
          value: stockValuationDisplay,
          meta: stockValuationMeta,
          tone: hasStockData ? (allStockReconciled ? "pass" : "danger") : "",
        })}
        ${kpiCard({
          label: "Planning exceptions",
          value: Number.isFinite(mrpExceptions) ? fmtNum(mrpExceptions, 0) : "—",
          meta: mrpMeta,
          tone: Number.isFinite(mrpExceptions) ? (mrpExceptions > 0 ? "warn" : "pass") : "",
        })}
        ${kpiCard({
          label: "SAP discrepancies",
          value: Number.isFinite(sapAnomalies) ? fmtNum(sapAnomalies, 0) : "—",
          meta: sapMeta,
          tone: Number.isFinite(sapAnomalies) ? (sapAnomalies > 0 ? "danger" : "pass") : "",
        })}
        ${kpiCard({
          label: "Compliance",
          value: Number.isFinite(compSummary.rate) ? fmtPct(compSummary.rate, 1) : "—",
          meta: Number.isFinite(compSummary.passed) && Number.isFinite(compSummary.total) && compSummary.total > 0
            ? `${fmtNum(compSummary.passed, 0)} of ${fmtNum(compSummary.total, 0)} documents valid`
            : "No checks recorded",
          tone: Number.isFinite(compSummary.rate) ? (compSummary.rate >= 99.9 ? "pass" : "warn") : "",
        })}
        ${kpiCard({
          label: "Projects & changes",
          value: etoCount != null || ecoCount != null ? `${etoCount ?? 0} / ${ecoCount ?? 0}` : "—",
          meta: etoCount != null || ecoCount != null
            ? "Projects / engineering changes"
            : "No active projects or changes",
        })}
        ${kpiCard({
          label: "Recorded events",
          value: hasTotalEvents ? fmtNum(totalEvents, 0) : "—",
          meta: "Workspace total",
        })}
      </div>
    `
    : "";

  stage.innerHTML = `
    <div class="view-header">
      <div>
        <h1 class="view-title">Overview</h1>
        ${headerSubtitle}
      </div>
      ${hasOperationsData ? `
        <div class="view-actions">
          <button type="button" class="btn btn-primary btn-sm" data-nav="configurator">Configure a quote</button>
          <button type="button" class="btn btn-subtle btn-sm" data-nav="sap-atp">Sales &amp; availability</button>
          <button type="button" class="btn btn-subtle btn-sm" data-nav="compliance">Compliance</button>
        </div>
      ` : ""}
    </div>

    ${isEmptyWorkspace ? renderEmptyWorkspaceCard() : ""}
    ${metricsHtml}
    ${renderAttentionSection()}
    ${renderPlants()}
    ${renderHsmCard()}

    <section class="card">
      <div class="card-header">
        <div>
          <h2 class="card-title">Event history</h2>
          <div class="card-subtitle">${esc(eventScopeSubtitle)}</div>
        </div>
      </div>
      <div class="card-toolbar">
        <div class="row">
          <div id="overview-entity-slot"></div>
          <label class="control-group">
            <span class="control-label">Type</span>
            <select id="ov-agg-filter" class="top-select" aria-label="Filter events by record type">
              <option value="">All types (${eventsList.length})</option>
              ${aggTypes.map((t) => `<option value="${esc(t)}">${esc(fmtEnum(t))}</option>`).join("")}
            </select>
          </label>
          <label class="control-group">
            <span class="control-label">Search</span>
            <input
              id="ov-event-search"
              type="text"
              placeholder="Search event, record, actor…"
              aria-label="Search event history"
              autocomplete="off"
              spellcheck="false"
              style="height: 30px; min-height: 30px; width: 210px; max-width: 100%;"
            >
          </label>
        </div>
        <span id="ov-events-summary" class="card-subtitle mono">${esc(renderEventsSummary(initialFilteredCount))}</span>
      </div>
      <div class="card-body-flush" id="ov-events-host">
        ${evRes.status === "rejected" ? errorBanner(evRes.reason, { context: "Event history unavailable" }) : renderEventsTable()}
      </div>
    </section>
  `;

  // Wire navigation buttons and attention rows
  stage.querySelectorAll("[data-nav]").forEach((btn) => {
    btn.addEventListener("click", () => ctx.navigate(btn.dataset.nav));
  });
  stage.querySelectorAll("[data-row-nav]").forEach((row) => {
    row.addEventListener("click", (ev) => {
      if (ev.target?.closest?.("button, a, input, select")) return;
      ctx.navigate(row.dataset.rowNav);
    });
  });

  if (hasHsm) {
    stage.querySelector("#ov-hsm-inspect")?.addEventListener("click", () => {
      ctx.openCodeDrawer({
        title: "Hardware ledger reconciliation",
        subtitle: "Read-only reconciliation report",
        content: JSON.stringify(sanitizeHardwareReport(hsm), null, 2),
        contentType: "application/json",
      });
    });
  }

  const syncAggregateOptions = () => {
    const sel = stage.querySelector("#ov-agg-filter");
    if (!sel || typeof sel.querySelector !== "function") return;
    const firstOpt = sel.querySelector('option[value=""]');
    if (firstOpt) {
      firstOpt.textContent = `All types (${eventsList.length})`;
    }
    if (typeof document !== "undefined" && typeof document.createElement === "function" && typeof sel.appendChild === "function") {
      const existing = new Set(Array.from(sel.options || []).map((opt) => opt.value));
      const latestTypes = [...new Set(eventsList.map((e) => String(e.aggregate_type || "").toLowerCase()).filter(Boolean))].sort();
      for (const t of latestTypes) {
        if (!existing.has(t)) {
          const opt = document.createElement("option");
          opt.value = t;
          opt.textContent = fmtEnum(t);
          sel.appendChild(opt);
        }
      }
    }
  };

  const bindEventHostInteractions = () => {
    const host = stage.querySelector("#ov-events-host");
    if (!host) return;
    const filtered = getFilteredEvents();
    host.querySelectorAll("[data-ev-idx]").forEach((row) => {
      row.addEventListener("click", () => {
        const ev = filtered[Number(row.dataset.evIdx)];
        if (!ev) return;
        ctx.openCodeDrawer({
          title: `Event · ${ev.event_type || "envelope"}`,
          subtitle: [
            ev.company || "",
            ev.aggregate_type || ev.aggregate_id ? `${ev.aggregate_type || ""}/${ev.aggregate_id || ""}` : "",
            ev.seq != null ? `seq ${ev.seq}` : "",
          ].filter(Boolean).join(" · "),
          content: JSON.stringify(ev, null, 2),
          contentType: "application/json",
        });
      });
    });
    host.querySelector("#ov-clear-event-filters")?.addEventListener("click", () => {
      aggFilter = "";
      searchQuery = "";
      const sel = stage.querySelector("#ov-agg-filter");
      if (sel) sel.value = "";
      const input = stage.querySelector("#ov-event-search");
      if (input) input.value = "";
      updateEventsView();
    });
  };

  const updateEventsView = () => {
    const host = stage.querySelector("#ov-events-host");
    if (host) {
      host.innerHTML = renderEventsTable();
      bindEventHostInteractions();
    }
    const summaryEl = stage.querySelector("#ov-events-summary");
    if (summaryEl) {
      summaryEl.textContent = renderEventsSummary(getFilteredEvents().length);
    }
  };

  bindEventHostInteractions();

  stage.querySelector("#ov-agg-filter")?.addEventListener("change", (ev) => {
    aggFilter = String(ev.target?.value || "");
    updateEventsView();
  });

  stage.querySelector("#ov-event-search")?.addEventListener("input", (ev) => {
    searchQuery = String(ev.target?.value || "");
    updateEventsView();
  });

  let changing = 0;
  stage.querySelector("#overview-entity-slot")?.addEventListener("change", async () => {
    const request = ++changing;
    const host = stage.querySelector("#ov-events-host");
    const summary = stage.querySelector("#ov-events-summary");
    const types = stage.querySelector("#ov-agg-filter");
    if (types) types.innerHTML = '<option value="">All types</option>';
    eventsList = [];
    aggFilter = "";
    if (summary) summary.textContent = "";
    if (host) host.innerHTML = loadingState("Loading events…");
    try {
      const raw = await ctx.api.events({ company: ctx.entity, limit: 40 });
      if (isStale() || request !== changing) return;
      eventsList = Array.isArray(raw) ? raw : (raw?.events || []);
      syncAggregateOptions();
      updateEventsView();
    } catch (err) {
      if (!isStale() && request === changing && host) host.innerHTML = errorBanner(err, { context: "Could not load events" });
    }
  });

  // Live SSE update handler
  const onSse = (e) => {
    const item = e.detail;
    if (!item) return;
    if (ctx.entity && item.company !== ctx.entity) return;
    eventsList = [item, ...eventsList].slice(0, 100);
    syncAggregateOptions();
    updateEventsView();
  };
  window.addEventListener("bomcad:sse-event", onSse);
  return () => window.removeEventListener("bomcad:sse-event", onSse);
}
