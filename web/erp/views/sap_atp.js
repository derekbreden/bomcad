// View 7: SAP S/4HANA + Business One Shadow Audit & Multi-Plant ATP/CTP Tester
// Live endpoints: GET /api/sap/audit + POST /api/sales/atp

import {
  esc,
  fmtDate,
  fmtEnum,
  fmtNum,
  fmtQty,
  toNum,
} from "../lib/format.js";
import { badge, banner, emptyState, errorBanner, kpiCard, statusTone } from "../lib/ui.js";

const ANOMALY_CATEGORIES = [
  { id: "all", label: "All Categories" },
  { id: "dirty_master_data", label: "1. Dirty Master" },
  { id: "drifted_or_broken_bom", label: "2. Drifted BOMs" },
  { id: "cad_erp_drift", label: "3. CAD ↔ ERP Drift" },
  { id: "intercompany_rekey_break", label: "4. B1 ↔ S/4 IC Breaks" },
  { id: "gr_ir_and_inventory_gl_break", label: "5. GR/IR & GL Breaks" },
  { id: "blind_regional_atp_gap", label: "6. Blind B1 ATP Gaps" },
];

export async function renderSapAtp(stage, ctx, isStale) {
  let audit = null;
  let auditError = null;
  let categoryFilter = "all";
  let atpResult = null;
  let atpError = null;
  let atpBusy = false;

  try {
    audit = await ctx.api.sapAudit();
  } catch (err) {
    auditError = err;
  }
  if (isStale()) return;

  const report = audit?.report || audit || {};
  const graph = report.graph || {};
  const anomalies = report.anomalies || [];
  const rescuePlans = report.rescue_plans || [];
  const summary = report.summary || {};
  const stats = graph.federation_stats || {};
  const s4Files = audit?.s4_extract_files || [];
  const b1Files = audit?.b1_extract_files || [];

  const entities = graph.entities
    ? (Array.isArray(graph.entities) ? graph.entities : Object.values(graph.entities))
    : [];

  // Build plant & part suggestions from live audit graph & rescue plans (zero hardcoded fake SKUs)
  const plantsSet = new Set();
  for (const e of entities) {
    for (const p of e.plants || []) plantsSet.add(p);
  }
  for (const plan of rescuePlans) {
    if (plan.b1_plant) plantsSet.add(plan.b1_plant);
    for (const leg of plan.legs || []) {
      if (leg.from_plant) plantsSet.add(leg.from_plant);
      if (leg.to_plant) plantsSet.add(leg.to_plant);
    }
  }
  const plants = [...plantsSet].sort();
  const defaultAtpPlant = plants.find((p) => p.startsWith("MX")) || plants[0] || "MX-01";

  const partsSet = new Set();
  for (const plan of rescuePlans) {
    if (plan.canonical_part_id) partsSet.add(plan.canonical_part_id);
  }
  if (graph.parts && typeof graph.parts === "object") {
    for (const k of Object.keys(graph.parts)) partsSet.add(k);
  }
  const partList = [...partsSet];
  const defaultPartId = rescuePlans[0]?.canonical_part_id || partList[0] || "";
  const defaultQty = rescuePlans[0]?.demanded_qty ? toNum(rescuePlans[0].demanded_qty, 5) : 5;
  const defaultDate = graph.as_of_date || "2026-06-20";

  let atpForm = {
    requesting_plant: defaultAtpPlant,
    part_id: defaultPartId,
    quantity: defaultQty,
    requested_date: defaultDate,
  };

  function renderAtpOutcome() {
    if (atpError) {
      return errorBanner(atpError, { context: "Multi-Plant ATP / CTP Evaluation Failed" });
    }
    if (atpBusy) {
      return banner({
        tone: "info",
        title: "Evaluating Global Multi-Plant ATP / Finite-Capacity CTP…",
        message: "Scanning local unrestricted stock, intercompany STO transfer lanes, and finite shop capacity.",
      });
    }
    if (!atpResult) return "";

    const r = atpResult;
    const legs = r.legs || [];
    const hasShortage = toNum(r.shortage_qty, 0) > 0;
    const isCrossPlant =
      r.fulfillment_path === "intercompany_sto" ||
      r.fulfillment_path === "split" ||
      legs.some((l) => l.source_plant && l.source_plant !== r.requesting_plant);

    return `
      <div class="stack" style="margin-top: 12px;">
        <div class="verdict-banner ${hasShortage ? "verdict-blocked" : "verdict-pass"}">
          <div>
            <div class="verdict-headline">
              ${hasShortage
                ? `PARTIAL PROMISE — SHORTAGE OF ${esc(fmtQty(r.shortage_qty))}`
                : `PROMISED ${esc(fmtQty(r.promised_qty))} VIA ${esc(fmtEnum(r.fulfillment_path).toUpperCase())}`}
            </div>
            <div style="margin-top: 3px;">
              ${esc(r.explanation || "")}
              ${r.promised_date ? ` · Earliest Complete Promise: <strong class="mono">${esc(fmtDate(r.promised_date))}</strong>` : ""}
              ${isCrossPlant ? ` · <strong>Eliminated regional B1 blind-ATP stockout!</strong>` : ""}
            </div>
          </div>
          <div class="row">
            ${badge(r.on_time ? "ON TIME" : "LATE / SPLIT", r.on_time ? "pass" : "warn")}
            ${badge(`Primary Source: ${r.source_plant || "—"}`, "accent")}
          </div>
        </div>

        ${legs.length ? `
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>
                  <th>Source Entity / Plant</th>
                  <th>Fulfillment Leg</th>
                  <th class="num">Allocated Qty</th>
                  <th>Ready Date</th>
                  <th>Logistics / CTP Details</th>
                </tr>
              </thead>
              <tbody>
                ${legs.map((leg) => `
                  <tr>
                    <td class="mono"><strong>${esc(leg.source_company)} / ${esc(leg.source_plant)}</strong></td>
                    <td>${badge(fmtEnum(leg.kind), statusTone(leg.kind?.kind || leg.kind))}</td>
                    <td class="num mono"><strong>${esc(fmtQty(leg.qty))}</strong></td>
                    <td class="mono">${esc(fmtDate(leg.available_date))}</td>
                    <td>${esc(leg.note)}</td>
                  </tr>
                `).join("")}
              </tbody>
            </table>
          </div>
        ` : ""}
      </div>
    `;
  }

  function render() {
    const filteredAnomalies =
      categoryFilter === "all"
        ? anomalies
        : anomalies.filter((a) => String(a.category) === categoryFilter);

    stage.innerHTML = `
      <div class="view-header">
        <div>
          <h1 class="view-title">SAP S/4HANA + Business One Shadow Audit &amp; Multi-Plant ATP</h1>
          <p class="view-subtitle">
            Unified federation across core S/4HANA plants and regional SAP B1 islands · 6-mode shadow-diff anomaly detector &amp; cross-plant ATP rescue
          </p>
        </div>
        <div class="view-actions">
          ${s4Files.length || b1Files.length ? badge(`${s4Files.length} S/4 CSVs · ${b1Files.length} B1 CSVs`, "neutral") : ""}
          ${graph.snapshot_id ? badge(`Snapshot: ${graph.snapshot_id}`, "neutral") : ""}
          ${graph.as_of_date ? badge(`As of ${fmtDate(graph.as_of_date)}`, "info") : ""}
        </div>
      </div>

      ${auditError ? errorBanner(auditError, { context: "Could not load /api/sap/audit" }) : ""}

      <!-- Visual Federation Topology -->
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Enterprise SAP Federation Topology</h2>
            <div class="card-subtitle">Core SAP S/4HANA entities + Regional SAP Business One island federated into one canonical BOMCAD graph</div>
          </div>
          ${badge(`${entities.length} Entities Federated`, "accent")}
        </div>
        <div class="card-body">
          ${entities.length ? `
            <div class="topology-grid">
              ${entities.map((ent) => {
                const origin = String(ent.origin || "");
                const isB1 = origin.includes("business_one");
                return `
                  <div class="topo-node ${isB1 ? "topo-b1" : "topo-s4"}">
                    <div class="row-between">
                      <span class="mono" style="font-size: 14px; font-weight: 700;">${esc(ent.company_code)}</span>
                      ${badge(fmtEnum(origin), isB1 ? "warn" : "info")}
                    </div>
                    <div class="row-between">
                      <span class="muted">Plants</span>
                      <span class="mono">${esc((ent.plants || []).join(", ") || "—")}</span>
                    </div>
                    <div class="row-between">
                      <span class="muted">Currency</span>
                      <span class="mono">${esc(ent.functional_currency)}</span>
                    </div>
                    <div class="muted" style="font-size: 11px;">
                      ${isB1 ? "Regional island (OITM/OITT/ORDR/OJDT) federated into global ATP" : "Core corporate S/4 (MARA/STPO/MARD/ACDOCA)"}
                    </div>
                  </div>
                `;
              }).join("")}
            </div>
            <div class="topo-hub">
              <div>
                <strong style="color: var(--accent-ink);">↓ Unified BOMCAD Enterprise Event Graph</strong>
                <div class="muted" style="font-size: 11.5px;">
                  Canonical SKU crosswalk, unified multi-level BOMs, real-time stock pools, and cross-entity ATP/CTP
                </div>
              </div>
              <div class="row">
                ${badge(`${stats.parts_federated ?? Object.keys(graph.parts || {}).length} Parts`, "neutral")}
                ${badge(`${stats.stock_events_appended ?? (graph.stock_balances || []).length} Stock Pools`, "neutral")}
                ${badge(`${stats.journal_entries_posted ?? 0} GL Posted`, "pass")}
                ${stats.journal_entries_quarantined ? badge(`${stats.journal_entries_quarantined} GL Quarantined`, "danger") : ""}
              </div>
            </div>
          ` : emptyState("No SAP federation topology loaded")}
        </div>
      </div>

      <!-- KPI Strip -->
      <div class="kpi-grid">
        ${kpiCard({ label: "Total Anomalies", value: String(summary.total_anomalies ?? anomalies.length), meta: `${summary.critical_count ?? 0} critical · ${summary.error_count ?? 0} error · ${summary.warning_count ?? 0} warn`, tone: anomalies.length > 0 ? "danger" : "pass" })}
        ${kpiCard({ label: "Blind B1 ATP Rescues", value: String(summary.rescue_plan_count ?? rescuePlans.length), meta: `Rescued qty: ${fmtQty(summary.total_rescued_qty)}`, tone: "accent" })}
        ${kpiCard({ label: "IC Links Audited", value: String((graph.intercompany_links || []).length), meta: `${(graph.intercompany_links || []).filter((l) => !l.matched).length} broken re-key links`, tone: "warn" })}
        ${kpiCard({ label: "AVC Rules Migrated", value: String(graph.avc_migration?.migrated_rules?.length ?? graph.variant_deps?.length ?? 0), meta: "SAP LO-VC → BOMCAD AVC", tone: "info" })}
      </div>

      <!-- Interactive Multi-Plant ATP / CTP Tester -->
      <div class="card" style="border-color: var(--accent-border);">
        <div class="card-header">
          <div>
            <h2 class="card-title">Live Multi-Plant ATP / Finite-Capacity CTP Tester (<code>POST /api/sales/atp</code>)</h2>
            <div class="card-subtitle">Test live cross-plant promising — prove regional <code>MX-01</code> can promise transferable stock from <code>US-01</code> / <code>DE-01</code></div>
          </div>
          ${badge("Real-Time Multi-Entity ATP", "accent")}
        </div>
        <div class="card-body">
          <form id="atp-form" class="form-grid" style="align-items: end;">
            <div class="field">
              <label for="atp-plant">Requesting Plant</label>
              <select id="atp-plant">
                ${(plants.length ? plants : ["MX-01", "US-01", "DE-01"]).map((p) => `
                  <option value="${esc(p)}" ${p === atpForm.requesting_plant ? "selected" : ""}>${esc(p)}</option>
                `).join("")}
              </select>
            </div>
            <div class="field">
              <label for="atp-part">Canonical Part ID</label>
              <input type="text" id="atp-part" list="atp-part-list" value="${esc(atpForm.part_id)}" placeholder="Select or type Part ID" required>
              <datalist id="atp-part-list">
                ${partList.map((pid) => `<option value="${esc(pid)}"></option>`).join("")}
              </datalist>
            </div>
            <div class="field">
              <label for="atp-qty">Quantity</label>
              <input type="number" id="atp-qty" min="1" step="1" value="${esc(atpForm.quantity)}" required>
            </div>
            <div class="field">
              <label for="atp-date">Requested Date</label>
              <input type="date" id="atp-date" value="${esc(atpForm.requested_date)}" required>
            </div>
            <div class="field">
              <button type="submit" class="btn btn-primary" ${atpBusy ? "disabled" : ""}>
                ${atpBusy ? "Evaluating ATP…" : "Evaluate Global ATP"}
              </button>
            </div>
          </form>
          <div id="atp-outcome-host">${renderAtpOutcome()}</div>
        </div>
      </div>

      <!-- Rescue Transfer Plans -->
      ${rescuePlans.length ? `
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Automated Intercompany STO Rescue Transfer Plans (${rescuePlans.length})</h2>
              <div class="card-subtitle">Click any rescue plan to pre-fill and execute a live <code>POST /api/sales/atp</code> check</div>
            </div>
          </div>
          <div class="card-body-flush">
            <div class="table-wrap">
              <table class="data-table">
                <thead>
                  <tr>
                    <th>B1 Plant / Order</th>
                    <th>Part (Canonical / B1)</th>
                    <th class="num">Demanded</th>
                    <th class="num">Local Avail</th>
                    <th class="num">Rescued Qty</th>
                    <th>Donor S/4 Transfer Legs</th>
                    <th>Action</th>
                  </tr>
                </thead>
                <tbody>
                  ${rescuePlans.map((p, idx) => `
                    <tr>
                      <td class="mono"><strong>${esc(p.b1_plant)}</strong> · ${esc(p.b1_doc_num)}</td>
                      <td class="mono"><strong>${esc(p.canonical_part_id)}</strong> <span class="muted">(${esc(p.b1_item_code)})</span></td>
                      <td class="num mono">${esc(fmtQty(p.demanded_qty, p.unit))}</td>
                      <td class="num mono text-danger">${esc(fmtQty(p.local_available_qty))}</td>
                      <td class="num mono text-pass"><strong>${esc(fmtQty(p.rescued_qty, p.unit))}</strong></td>
                      <td>
                        ${(p.legs || []).map((l) => `
                          <span class="badge badge-info mono">${esc(l.from_plant)} → ${esc(l.to_plant)}: ${esc(fmtQty(l.transfer_qty))} (${l.estimated_lead_days}d)</span>
                        `).join(" ")}
                      </td>
                      <td>
                        <button type="button" class="btn btn-subtle btn-xs" data-test-rescue="${idx}">Test Live ATP</button>
                      </td>
                    </tr>
                  `).join("")}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      ` : ""}

      <!-- 6-Mode Shadow Anomaly Table -->
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">6-Mode Shadow-Diff Anomaly Detector (${filteredAnomalies.length} / ${anomalies.length})</h2>
            <div class="card-subtitle">Deterministic audit across S/4HANA extracts, B1 regional extracts, GL ledgers, and 3D CAD scenes</div>
          </div>
        </div>
        <div class="card-body" style="padding-bottom: 10px;">
          <div class="chip-row">
            ${ANOMALY_CATEGORIES.map((cat) => {
              const count =
                cat.id === "all"
                  ? anomalies.length
                  : (summary.by_category?.[cat.id] ?? anomalies.filter((a) => a.category === cat.id).length);
              return `
                <button type="button" class="chip ${categoryFilter === cat.id ? "active" : ""}" data-cat="${cat.id}">
                  <span>${esc(cat.label)}</span>
                  <span class="mono">(${count})</span>
                </button>
              `;
            }).join("")}
          </div>
        </div>
        <div class="card-body-flush">
          ${filteredAnomalies.length ? `
            <div class="table-wrap">
              <table class="data-table">
                <thead>
                  <tr>
                    <th>Severity</th>
                    <th>Category</th>
                    <th>Code / Record</th>
                    <th>Entities</th>
                    <th>Finding</th>
                    <th>Remediation</th>
                  </tr>
                </thead>
                <tbody>
                  ${filteredAnomalies.map((a) => `
                    <tr>
                      <td>${badge(fmtEnum(a.severity), statusTone(a.severity))}</td>
                      <td>${badge(fmtEnum(a.category), "neutral")}</td>
                      <td class="mono">
                        <div><strong>${esc(a.code)}</strong></div>
                        <div class="muted" style="font-size: 11px;">${esc(a.record_id)}</div>
                      </td>
                      <td class="mono">${esc((a.entities || []).join(", "))}</td>
                      <td>${esc(a.description)}</td>
                      <td class="muted">${esc(a.remediation)}</td>
                    </tr>
                  `).join("")}
                </tbody>
              </table>
            </div>
          ` : emptyState("Zero anomalies in selected category")}
        </div>
      </div>
    `;

    // Wire filters & ATP tester
    stage.querySelectorAll("[data-cat]").forEach((btn) => {
      btn.addEventListener("click", () => {
        categoryFilter = btn.dataset.cat;
        render();
      });
    });

    stage.querySelectorAll("[data-test-rescue]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const plan = rescuePlans[Number(btn.dataset.testRescue)];
        if (!plan) return;
        atpForm = {
          requesting_plant: plan.b1_plant || defaultAtpPlant,
          part_id: plan.canonical_part_id,
          quantity: toNum(plan.demanded_qty, 5),
          requested_date: defaultDate,
        };
        runAtp();
      });
    });

    stage.querySelector("#atp-form")?.addEventListener("submit", (ev) => {
      ev.preventDefault();
      atpForm = {
        requesting_plant: stage.querySelector("#atp-plant")?.value || defaultAtpPlant,
        part_id: stage.querySelector("#atp-part")?.value?.trim() || "",
        quantity: Number(stage.querySelector("#atp-qty")?.value || 1),
        requested_date: stage.querySelector("#atp-date")?.value || defaultDate,
      };
      runAtp();
    });
  }

  async function runAtp() {
    atpBusy = true;
    atpError = null;
    render();
    try {
      const res = await ctx.api.salesAtp({
        requesting_plant: atpForm.requesting_plant,
        part_id: atpForm.part_id,
        quantity: atpForm.quantity,
        requested_date: atpForm.requested_date,
      });
      if (isStale()) return;
      atpResult = res;
      atpBusy = false;
      render();
    } catch (err) {
      if (isStale()) return;
      atpError = err;
      atpBusy = false;
      render();
    }
  }

  render();
}
