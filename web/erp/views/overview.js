// View 1: Executive Overview (/api/overview + /api/events + live SSE)

import {
  esc,
  fmtDate,
  fmtEnum,
  fmtMoney,
  fmtNum,
  fmtPct,
  pick,
  toNum,
} from "../lib/format.js";
import { badge, banner, emptyState, errorBanner, kpiCard, statusTone } from "../lib/ui.js";

function normalizeCompanies(overview) {
  const list = pick(overview, "companies", "entities") || [];
  return Array.isArray(list) ? list : Object.values(list);
}

function normalizePlants(overview) {
  const list = pick(overview, "plants") || [];
  return Array.isArray(list) ? list : Object.values(list);
}

function extractHsm(overview) {
  return pick(overview, "homesodamachine", "hsm_reconciliation", "hsm_reconciliation_opt", "hsm");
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

export async function renderOverview(stage, ctx, isStale) {
  const [ovRes, evRes] = await Promise.allSettled([
    ctx.api.overview(),
    ctx.api.events({ company: ctx.entity, limit: 40 }),
  ]);

  if (isStale()) return;

  if (ovRes.status === "rejected") {
    stage.innerHTML = errorBanner(ovRes.reason, { context: "Could not load /api/overview" });
    return;
  }

  const ov = ovRes.value || {};
  const rawEvents = evRes.status === "fulfilled" ? evRes.value : [];
  let eventsList = Array.isArray(rawEvents) ? rawEvents : (rawEvents?.events || []);
  let aggFilter = "";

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

  const totalEvents = pick(ov, "total_events", "event_count") ?? ctx.health?.event_count;
  const stockValuationRaw = pick(ov, "total_stock_valuation", "stock_valuation", "inventory_valuation");
  const stockArray = Array.isArray(stockValuationRaw) ? stockValuationRaw : null;
  const stockReconciledCount = stockArray
    ? stockArray.filter((s) => s.is_reconciled !== false).length
    : 0;
  const stockTotalPools = stockArray
    ? stockArray.reduce((n, s) => n + (s.active_positions || 0), 0)
    : 0;
  const stockValuationDisplay = stockArray
    ? (stockArray.length ? `${stockReconciledCount}/${stockArray.length} Reconciled` : "—")
    : (stockValuationRaw != null ? fmtMoney(stockValuationRaw, ccy) : "—");
  const allStockReconciled = ov.all_stock_reconciled !== false;
  const stockValuationMeta = stockArray && stockArray.length
    ? (allStockReconciled
        ? `${stockTotalPools} MATDOC pools · GL 0.00 proof`
        : `${stockTotalPools} MATDOC pools · check subledger variance`)
    : (allStockReconciled ? "MATDOC == GL 0.00 Proof" : "Check subledger variance");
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
  const consolidationBalanced =
    pick(ov, "consolidation_balanced") ??
    ov.consolidation?.is_balanced ??
    ov.consolidation?.balance_sheet?.is_balanced;

  const mrpExceptions =
    pick(ov, "open_mrp_exceptions", "mrp_exceptions_count", "mrp_exceptions") ??
    ov.mrp?.open_exceptions_count ??
    ov.mrp?.exceptions_count;
  const sapAnomalies =
    pick(ov, "sap_anomalies_detected", "sap_anomalies_count", "sap_anomalies") ??
    ov.sap?.total_anomalies;
  const etoCount =
    pick(ov, "eto_projects_count", "eto_projects") ??
    (Array.isArray(ov.eto_projects) ? ov.eto_projects.length : undefined);
  const ecoCount =
    pick(ov, "ecos_count", "eco_count", "ecos") ??
    (Array.isArray(ov.ecos) ? ov.ecos.length : undefined);
  const compSummary = extractComplianceSummary(ov);
  const hsm = extractHsm(ov);

  const renderEventsTable = () => {
    const filtered = aggFilter
      ? eventsList.filter((e) => String(e.aggregate_type || "").toLowerCase() === aggFilter)
      : eventsList;
    if (!filtered.length) {
      return emptyState("No matching domain events", "Events appear here as operations post to the EventStore.");
    }
    return `
      <div class="table-wrap" style="max-height: 380px; overflow-y: auto;">
        <table class="data-table">
          <thead>
            <tr>
              <th>Seq</th>
              <th>Occurred</th>
              <th>Company / Plant</th>
              <th>Aggregate</th>
              <th>Event Type</th>
              <th>Actor</th>
              <th>Commit</th>
            </tr>
          </thead>
          <tbody>
            ${filtered.slice(0, 60).map((ev, idx) => `
              <tr class="clickable" data-ev-idx="${idx}">
                <td class="mono muted">${ev.seq != null ? esc(ev.seq) : "—"}</td>
                <td class="mono">${esc(fmtDate(ev.occurred_at || ev.recorded_at))}</td>
                <td class="mono">${esc(ev.company || "—")}${ev.plant ? ` / ${esc(ev.plant)}` : ""}</td>
                <td>${badge(ev.aggregate_type || "event", "neutral")} <span class="mono">${esc(ev.aggregate_id || "")}</span></td>
                <td><span class="badge badge-accent mono">${esc(ev.event_type || "—")}</span></td>
                <td class="mono muted">${esc(ev.actor_id || "—")}</td>
                <td class="mono muted">${ev.git_commit ? esc(String(ev.git_commit).slice(0, 8)) : "—"}</td>
              </tr>
            `).join("")}
          </tbody>
        </table>
      </div>
    `;
  };

  const renderPlantCards = () => {
    const items = plants.length
      ? plants
      : companies.map((c) => ({
          id: c.code,
          company: c.code,
          name: c.legal_name,
          city: c.country_iso2,
          country_iso2: c.country_iso2,
        }));

    if (!items.length) {
      return emptyState("No plants configured in workspace", "Connect a multi-entity workspace to inspect global plant cards.");
    }

    return `
      <div class="grid-3">
        ${items.map((p) => {
          const co = companyMap.get(p.company) || {};
          const entityStock = stockByCompany.get(p.company) || null;
          const origin = pick(p, "erp_origin", "origin") || co.erp_origin || "native";
          const isB1 = String(origin).toLowerCase().includes("business_one") || String(origin).toLowerCase().includes("b1");
          const functionalCcy = pick(p, "functional_currency", "currency") || co.functional_currency || "";
          const stockVal = entityStock?.total_inventory_value ?? pick(p, "stock_valuation", "inventory_value") ?? pick(co, "stock_valuation", "inventory_value");
          const stockReconciled = entityStock?.is_reconciled;
          const activePools = entityStock?.active_positions;
          const openOrders = pick(p, "open_orders", "open_work_orders", "work_orders_count");
          const excCount = pick(p, "mrp_exceptions", "exceptions_count");
          return `
            <div class="card">
              <div class="card-header">
                <div>
                  <div class="card-title">
                    <span class="mono">${esc(p.id || p.plant || p.company)}</span>
                    ${badge(fmtEnum(origin), isB1 ? "warn" : "info")}
                  </div>
                  <div class="card-subtitle">${esc(p.name || co.legal_name || "")}</div>
                </div>
                ${functionalCcy ? badge(functionalCcy, "accent") : ""}
              </div>
              <div class="card-body stack" style="gap: 8px;">
                <div class="row-between">
                  <span class="muted">Legal Entity</span>
                  <span class="mono">${esc(p.company || co.code || "—")}${co.tax_id ? ` · ${esc(co.tax_id)}` : ""}</span>
                </div>
                <div class="row-between">
                  <span class="muted">Location</span>
                  <span>${esc([p.city, p.country_iso2 || co.country_iso2].filter(Boolean).join(", ") || "—")}</span>
                </div>
                ${stockVal != null ? `
                  <div class="row-between">
                    <span class="muted">Inventory Valuation</span>
                    <span class="num mono">
                      ${esc(fmtMoney(stockVal, functionalCcy || ccy))}
                      ${stockReconciled !== undefined ? ` ${badge(stockReconciled ? "GL 0.00" : "Var", stockReconciled ? "pass" : "danger")}` : ""}
                    </span>
                  </div>
                ` : ""}
                ${activePools != null ? `
                  <div class="row-between">
                    <span class="muted">Active MATDOC Pools</span>
                    <span class="num mono">${esc(activePools)}</span>
                  </div>
                ` : ""}
                ${openOrders != null ? `
                  <div class="row-between">
                    <span class="muted">Open Orders</span>
                    <span class="num mono">${esc(openOrders)}</span>
                  </div>
                ` : ""}
                ${excCount != null ? `
                  <div class="row-between">
                    <span class="muted">MRP Exceptions</span>
                    ${badge(String(excCount), Number(excCount) > 0 ? "warn" : "pass")}
                  </div>
                ` : ""}
                <div class="row" style="margin-top: 4px;">
                  <button class="btn btn-subtle btn-xs" data-nav="mrp">MD04 Plan</button>
                  <button class="btn btn-subtle btn-xs" data-nav="ledger">Stock Ledger</button>
                  <button class="btn btn-subtle btn-xs" data-nav="finance">GL / Statements</button>
                </div>
              </div>
            </div>
          `;
        }).join("")}
      </div>
    `;
  };

  const renderHsmCard = () => {
    if (!hsm || hsm.available === false) {
      return `
        <div class="card">
          <div class="card-header">
            <h2 class="card-title">Live <code>homesodamachine.com</code> Reconciliation</h2>
            ${badge("Not Mounted", "neutral")}
          </div>
          <div class="card-body">
            <p class="muted" style="margin: 0;">
              The optional real-world <code>homesodamachine</code> ledger dataset was not detected on disk for this workspace.
              All VoltTrack enterprise modules remain fully active.
            </p>
          </div>
        </div>
      `;
    }

    const report = hsm.report || hsm;
    const spendVal = report.purchase_spend_computed || report.purchase_spend;
    const discrepancies = Array.isArray(report.discrepancies)
      ? report.discrepancies.length
      : toNum(pick(report, "discrepancies_count", "discrepancies"), 0);
    const hasMetrics = report.parts_total != null || spendVal != null;
    const clean =
      report.is_clean !== undefined && report.is_clean !== null
        ? Boolean(report.is_clean)
        : discrepancies === 0;

    const hsmCards = hasMetrics
      ? [
          kpiCard({ label: "Real SKUs", value: report.parts_total != null ? fmtNum(report.parts_total, 0) : "—", meta: report.bom_edges != null ? `${report.bom_edges} BOM edges · depth ${report.bom_max_depth ?? "—"}` : "Live hardware catalog" }),
          kpiCard({ label: "Verified Spend", value: spendVal ? fmtMoney(spendVal, "USD") : "—", meta: report.purchase_spend_delta ? `Delta: ${fmtMoney(report.purchase_spend_delta, "USD")}` : "Exact-cent purchase reconciliation", tone: "pass" }),
          report.stock_resources_total != null ? kpiCard({ label: "Stock Resources", value: fmtNum(report.stock_resources_total, 0), meta: `${report.stock_events_total ?? "—"} stock events` }) : "",
          report.events_ingested != null ? kpiCard({ label: "Ingested Events", value: fmtNum(report.events_ingested, 0), meta: "Read-only isolated EventStore", tone: "accent" }) : "",
          report.fitted_checks_total != null ? kpiCard({ label: "Physical Fit Checks", value: fmtNum(report.fitted_checks_total, 0), meta: `${report.fitted_unique_materials ?? "—"} materials verified`, tone: "info" }) : "",
        ].filter(Boolean)
      : [];

    return `
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Live <code>homesodamachine.com</code> Read-Only Ledger</h2>
            <div class="card-subtitle mono">${esc(report.hsm_root || report.path || "Read-only reconciliation from live hardware ledger")}</div>
          </div>
          <div class="row">
            ${hasMetrics
              ? badge(clean ? "0 Discrepancies · Exact Cent" : `${discrepancies} Discrepancies`, clean ? "pass" : "danger")
              : badge("Detected on Disk · Ready to Scan", "info")}
            <button class="btn btn-subtle btn-sm" data-nav="ledger">${hasMetrics ? "Inspect Details →" : "Run Live Scan →"}</button>
          </div>
        </div>
        <div class="card-body">
          ${hasMetrics ? `
            <div class="kpi-grid${hsmCards.length === 5 ? " kpi-grid-5" : hsmCards.length === 3 ? " kpi-grid-3" : ""}">
              ${hsmCards.join("")}
            </div>
          ` : `
            <p class="muted" style="margin: 0;">
              Live repository detected at <code>${esc(report.path || "homesodamachine")}</code>. Open <strong>Stock Ledger &amp; HSM</strong> to execute full read-only BOM, purchase spend, labor, machine-time, and clearance reconciliation.
            </p>
          `}
        </div>
      </div>
    `;
  };

  const aggTypes = [...new Set(eventsList.map((e) => String(e.aggregate_type || "").toLowerCase()).filter(Boolean))].sort();

  stage.innerHTML = `
    <div class="view-header">
      <div>
        <h1 class="view-title">Executive Command Overview</h1>
        <p class="view-subtitle">
          Live consolidated position across ${companies.length || "—"} legal entities &amp; ${plants.length || "—"} plants ·
          ${ov.workspace_name ? esc(ov.workspace_name) : "BOMCAD Enterprise Graph"}
          ${ov.fiscal_year ? ` · FY ${esc(ov.fiscal_year)}` : ""}
        </p>
      </div>
      <div class="view-actions">
        <button class="btn btn-primary btn-sm" data-nav="configurator">Launch 3D CPQ</button>
        <button class="btn btn-subtle btn-sm" data-nav="sap-atp">SAP Shadow Audit</button>
        <button class="btn btn-subtle btn-sm" data-nav="compliance">Compliance Center</button>
      </div>
    </div>

    <div class="kpi-grid">
      ${kpiCard({
        label: `Consolidated Revenue (${ccy})`,
        value: consolidatedRevenue != null ? fmtMoney(consolidatedRevenue, ccy) : "—",
        meta: eliminationsCount != null ? `${eliminationsCount} IC eliminations applied` : "Post-elimination group P&L",
        tone: "accent",
      })}
      ${kpiCard({
        label: `Consolidated Net Income`,
        value: consolidatedNetIncome != null ? fmtMoney(consolidatedNetIncome, ccy) : "—",
        meta: consolidationBalanced === true ? "Consolidated BS Balanced (0.00)" : consolidationBalanced === false ? "Check BS Balance" : "IAS 21 / ASC 830 translated",
        tone: consolidationBalanced === false ? "danger" : "pass",
      })}
      ${kpiCard({
        label: "Inventory Subledger",
        value: stockValuationDisplay,
        meta: stockValuationMeta,
        tone: allStockReconciled ? "pass" : "danger",
      })}
      ${kpiCard({
        label: "Open MRP Exceptions",
        value: mrpExceptions != null ? String(Array.isArray(mrpExceptions) ? mrpExceptions.length : mrpExceptions) : "—",
        meta: "MD04 Expedite / Shortage / Past Due",
        tone: toNum(mrpExceptions, 0) > 0 ? "warn" : "pass",
      })}
      ${kpiCard({
        label: "SAP Shadow Anomalies",
        value: sapAnomalies != null ? String(Array.isArray(sapAnomalies) ? sapAnomalies.length : sapAnomalies) : "—",
        meta: "6-mode S/4 + B1 + CAD diff",
        tone: toNum(sapAnomalies, 0) > 0 ? "danger" : "pass",
      })}
      ${kpiCard({
        label: "Statutory Compliance",
        value: Number.isFinite(compSummary.rate) ? fmtPct(compSummary.rate, 1) : "—",
        meta: Number.isFinite(compSummary.passed) && Number.isFinite(compSummary.total)
          ? `${compSummary.passed} / ${compSummary.total} XSD & OpenSSL valid`
          : "US / DE XRechnung / MX CFDI 4.0",
        tone: Number.isFinite(compSummary.rate) && compSummary.rate >= 99.9 ? "pass" : "warn",
      })}
      ${kpiCard({
        label: "ETO Projects & ECOs",
        value: `${etoCount ?? "—"} / ${ecoCount ?? "—"}`,
        meta: "Active WBS projects / 3D ECOs",
      })}
      ${kpiCard({
        label: "Append-Only Events",
        value: totalEvents != null ? fmtNum(totalEvents, 0) : "—",
        meta: "SQLite WAL + EventStore replay",
      })}
    </div>

    <section class="stack">
      <div class="row-between">
        <h2 style="margin: 0; font-size: 13.5px; font-weight: 700;">Global Multi-Entity Plant Network</h2>
        <span class="muted">Unified S/4HANA + Federated SAP Business One</span>
      </div>
      ${renderPlantCards()}
    </section>

    ${renderHsmCard()}

    <section class="card">
      <div class="card-header">
        <div>
          <h2 class="card-title">Live Append-Only Event Stream</h2>
          <div class="card-subtitle">Real-time envelopes from <code>/api/events</code> + <code>/api/stream</code> · Click any row to inspect payload</div>
        </div>
        <div class="row">
          <select id="ov-agg-filter" aria-label="Filter events by aggregate type">
            <option value="">All Aggregates (${eventsList.length})</option>
            ${aggTypes.map((t) => `<option value="${esc(t)}">${esc(t)}</option>`).join("")}
          </select>
        </div>
      </div>
      <div class="card-body-flush" id="ov-events-host">
        ${evRes.status === "rejected" ? errorBanner(evRes.reason, { context: "Event log unavailable" }) : renderEventsTable()}
      </div>
    </section>
  `;

  // Wire quick navigation buttons
  stage.querySelectorAll("[data-nav]").forEach((btn) => {
    btn.addEventListener("click", () => ctx.navigate(btn.dataset.nav));
  });

  const bindEventRowClicks = () => {
    const host = stage.querySelector("#ov-events-host");
    if (!host) return;
    const filtered = aggFilter
      ? eventsList.filter((e) => String(e.aggregate_type || "").toLowerCase() === aggFilter)
      : eventsList;
    host.querySelectorAll("[data-ev-idx]").forEach((row) => {
      row.addEventListener("click", () => {
        const ev = filtered[Number(row.dataset.evIdx)];
        if (!ev) return;
        ctx.openCodeDrawer({
          title: `Event · ${ev.event_type || "envelope"}`,
          subtitle: `${ev.company || ""} · ${ev.aggregate_type || ""}/${ev.aggregate_id || ""} · seq ${ev.seq ?? "—"}`,
          content: JSON.stringify(ev, null, 2),
          contentType: "application/json",
        });
      });
    });
  };
  bindEventRowClicks();

  stage.querySelector("#ov-agg-filter")?.addEventListener("change", (ev) => {
    aggFilter = ev.target.value;
    const host = stage.querySelector("#ov-events-host");
    if (host) {
      host.innerHTML = renderEventsTable();
      bindEventRowClicks();
    }
  });

  // Live SSE update handler
  const onSse = (e) => {
    const item = e.detail;
    if (!item) return;
    if (ctx.entity && item.company && item.company !== ctx.entity) return;
    eventsList = [item, ...eventsList].slice(0, 100);
    const host = stage.querySelector("#ov-events-host");
    if (host) {
      host.innerHTML = renderEventsTable();
      bindEventRowClicks();
    }
  };
  window.addEventListener("bomcad:sse-event", onSse);
  return () => window.removeEventListener("bomcad:sse-event", onSse);
}
