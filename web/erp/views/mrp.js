// View 3: Time-Phased MRP (MD04), Finite-Capacity APS & Branchable What-If Simulator
// Live endpoints: GET /api/mrp/md04?plant= + POST /api/mrp/what-if

import {
  esc,
  fmtDate,
  fmtEnum,
  fmtMoney,
  fmtNum,
  fmtPct,
  fmtQty,
  pick,
  toNum,
} from "../lib/format.js";
import {
  badge,
  banner,
  emptyState,
  errorBanner,
  kpiCard,
  partLink,
  progressBar,
  statusTone,
} from "../lib/ui.js";

function normalizeMd04Map(payload) {
  const mrp = payload?.mrp || payload?.mrp_output || payload || {};
  const raw = mrp.md04 || payload?.md04 || {};
  if (Array.isArray(raw)) {
    return raw.map((item) => [item.part_id || item.part, item]);
  }
  return Object.entries(raw);
}

function normalizeWorkCenterLoads(payload) {
  const aps = payload?.aps || payload?.aps_schedule || {};
  const raw = aps.work_center_loads || payload?.work_center_loads || {};
  if (Array.isArray(raw)) return raw;
  return Object.entries(raw).map(([id, val]) => ({ work_center_id: id, ...val }));
}

function formatMd04Kind(kind) {
  if (!kind) return "—";
  if (typeof kind === "string") return fmtEnum(kind);
  const keys = Object.keys(kind);
  if (keys.length === 1) {
    const k = keys[0];
    const inner = kind[k];
    if (typeof inner === "string") return `${fmtEnum(k)} · ${fmtEnum(inner)}`;
    if (inner && typeof inner === "object") {
      return `${fmtEnum(k)} · ${fmtEnum(inner)}`;
    }
    return fmtEnum(k);
  }
  return fmtEnum(kind);
}

export async function renderMrp(stage, ctx, isStale) {
  let selectedPlant = "";
  let selectedPartId = "";
  let selectedOrderId = "";
  let md04Payload = null;
  let whatIfResult = null;
  let whatIfError = null;
  let whatIfBusy = false;

  async function loadMrp() {
    try {
      const data = await ctx.api.mrpMd04(selectedPlant);
      if (isStale()) return;
      md04Payload = data || {};
      const entries = normalizeMd04Map(md04Payload);
      if (!selectedPartId || !entries.some(([pid]) => pid === selectedPartId)) {
        selectedPartId = entries[0]?.[0] || "";
      }
      const plannedOrders = md04Payload?.mrp?.planned_orders || md04Payload?.planned_orders || [];
      if (!selectedOrderId || !plannedOrders.some((o) => o.id === selectedOrderId)) {
        selectedOrderId = plannedOrders[0]?.id || "";
      }
      render();
    } catch (err) {
      if (!isStale()) {
        stage.innerHTML = errorBanner(err, { context: "Could not load /api/mrp/md04" });
      }
    }
  }

  function renderWhatIfDiff() {
    if (whatIfError) {
      return errorBanner(whatIfError, { context: "What-If Simulation Failed" });
    }
    if (whatIfBusy) {
      return banner({
        tone: "info",
        title: "Running Branchable What-If MRP + Finite-Capacity APS Simulation…",
        message: "Cloning baseline snapshot, applying deltas, and diffing baseline vs. scenario outcomes.",
      });
    }
    if (!whatIfResult) return "";

    const diff = whatIfResult.diff || whatIfResult;
    const newShortages = diff.new_shortages || [];
    const resolvedShortages = diff.resolved_shortages || [];
    const delayed = diff.delayed_root_orders || [];
    const bottlenecks = diff.capacity_bottlenecks || [];
    const deltaSpend = toNum(diff.delta_spend, 0);

    return `
      <div class="card" style="border-color: var(--accent-border);">
        <div class="card-header">
          <div>
            <h2 class="card-title">Live Baseline vs. Scenario <code>MrpDiff</code> — ${esc(whatIfResult.scenario_name || "What-If Branch")}</h2>
            <div class="card-subtitle">Isolated non-mutating MRP + APS branch diff</div>
          </div>
          ${badge(newShortages.length || delayed.length ? "Impact Detected" : "Zero Regressions", newShortages.length || delayed.length ? "warn" : "pass")}
        </div>
        <div class="card-body stack">
          <div class="kpi-grid">
            ${kpiCard({
              label: "New Shortages",
              value: String(newShortages.length),
              meta: `${resolvedShortages.length} resolved vs baseline`,
              tone: newShortages.length > 0 ? "danger" : "pass",
            })}
            ${kpiCard({
              label: "Delayed Root Orders",
              value: String(delayed.length),
              meta: "Customer / WBS delivery slips",
              tone: delayed.length > 0 ? "danger" : "pass",
            })}
            ${kpiCard({
              label: "Delta Planned Spend",
              value: fmtMoney(diff.delta_spend, "USD", { signed: true }),
              meta: `Base ${fmtMoney(diff.baseline_total_spend, "USD")} → Scen ${fmtMoney(diff.scenario_total_spend, "USD")}`,
              tone: deltaSpend > 0 ? "warn" : "pass",
            })}
            ${kpiCard({
              label: "Planned Order Delta",
              value: `${Number(diff.planned_order_count_delta || 0) >= 0 ? "+" : ""}${diff.planned_order_count_delta ?? 0}`,
              meta: `${bottlenecks.length} work centers shifted`,
              tone: "info",
            })}
          </div>

          ${delayed.length ? `
            <div>
              <div class="control-label" style="margin-bottom: 6px;">Delayed Root Orders</div>
              <div class="table-wrap">
                <table class="data-table">
                  <thead>
                    <tr>
                      <th>Root Demand</th>
                      <th>Part</th>
                      <th>Requested</th>
                      <th>Baseline Feasible</th>
                      <th>Scenario Feasible</th>
                      <th class="num">Delay</th>
                      <th>Cause</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${delayed.map((d) => `
                      <tr>
                        <td class="mono"><strong>${esc(d.root_demand_id)}</strong></td>
                        <td class="mono">${partLink(d.part_id)}</td>
                        <td class="mono">${esc(fmtDate(d.requested_due_date))}</td>
                        <td class="mono">${esc(fmtDate(d.baseline_feasible_date))}</td>
                        <td class="mono text-danger"><strong>${esc(fmtDate(d.scenario_feasible_date))}</strong></td>
                        <td class="num mono text-danger">+${esc(d.additional_delay_days)}d</td>
                        <td>${esc(d.cause)}</td>
                      </tr>
                    `).join("")}
                  </tbody>
                </table>
              </div>
            </div>
          ` : ""}

          ${newShortages.length ? `
            <div>
              <div class="control-label" style="margin-bottom: 6px;">New Scenario Shortages / Exceptions</div>
              <div class="table-wrap">
                <table class="data-table">
                  <thead>
                    <tr>
                      <th>Part</th>
                      <th>Kind</th>
                      <th>Reference</th>
                      <th>Date</th>
                      <th class="num">Qty</th>
                      <th>Message</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${newShortages.map((s) => `
                      <tr>
                        <td class="mono">${partLink(s.part_id)}</td>
                        <td>${badge(fmtEnum(s.kind), statusTone(s.kind))}</td>
                        <td class="mono">${esc(s.reference_id)}</td>
                        <td class="mono">${esc(fmtDate(s.date))}</td>
                        <td class="num mono">${esc(fmtQty(s.qty))}</td>
                        <td>${esc(s.message)}</td>
                      </tr>
                    `).join("")}
                  </tbody>
                </table>
              </div>
            </div>
          ` : ""}

          ${bottlenecks.length ? `
            <div>
              <div class="control-label" style="margin-bottom: 6px;">Work Center Bottleneck Shifts</div>
              <div class="table-wrap">
                <table class="data-table">
                  <thead>
                    <tr>
                      <th>Work Center</th>
                      <th class="num">Baseline Peak</th>
                      <th class="num">Scenario Peak</th>
                      <th class="num">Overloaded Days</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${bottlenecks.map((b) => `
                      <tr>
                        <td class="mono"><strong>${esc(b.work_center_id)}</strong></td>
                        <td class="num mono">${esc(fmtPct(b.baseline_peak_load_pct))}</td>
                        <td class="num mono ${toNum(b.scenario_peak_load_pct, 0) > 100 ? "text-danger" : ""}"><strong>${esc(fmtPct(b.scenario_peak_load_pct))}</strong></td>
                        <td class="num mono">${esc(b.baseline_overloaded_days)} → ${esc(b.scenario_overloaded_days)} (${b.additional_overloaded_days >= 0 ? "+" : ""}${esc(b.additional_overloaded_days)})</td>
                      </tr>
                    `).join("")}
                  </tbody>
                </table>
              </div>
            </div>
          ` : ""}
        </div>
      </div>
    `;
  }

  function render() {
    const mrp = md04Payload?.mrp || md04Payload?.mrp_output || md04Payload || {};
    const aps = md04Payload?.aps || md04Payload?.aps_schedule || {};
    const md04Entries = normalizeMd04Map(md04Payload);
    const plannedOrders = mrp.planned_orders || [];
    const peggingLinks = mrp.pegging_links || [];
    const exceptions = mrp.exceptions || [];
    const wcLoads = normalizeWorkCenterLoads(md04Payload);

    const plantsSet = new Set();
    for (const [, list] of md04Entries) {
      if (list?.plant) plantsSet.add(list.plant);
    }
    for (const o of plannedOrders) {
      if (o?.plant) plantsSet.add(o.plant);
    }
    if (Array.isArray(md04Payload?.plants)) {
      for (const p of md04Payload.plants) plantsSet.add(typeof p === "string" ? p : p.id || p.plant);
    }
    const plants = [...plantsSet].filter(Boolean).sort();

    const activeMd04 = md04Entries.find(([pid]) => pid === selectedPartId)?.[1] || md04Entries[0]?.[1];
    const partIds = md04Entries.map(([pid]) => pid);
    const activePegging = peggingLinks.filter(
      (l) => !selectedOrderId || l.planned_order_id === selectedOrderId || l.part_id === selectedPartId,
    );
    const planningDate = mrp.planning_date || aps.planning_date || "2026-06-15";

    stage.innerHTML = `
      <div class="view-header">
        <div>
          <h1 class="view-title">Time-Phased MRP (<code>MD04</code>) &amp; What-If Simulator</h1>
          <p class="view-subtitle">
            Low-level code net requirements explosion, multi-level demand pegging, finite-capacity APS scheduling, and branchable what-if diffs
          </p>
        </div>
        <div class="view-actions">
          <label class="control-group">
            <span class="control-label">Plant</span>
            <select id="mrp-plant-filter" class="top-select">
              <option value="">All Plants</option>
              ${plants.map((p) => `<option value="${esc(p)}" ${p === selectedPlant ? "selected" : ""}>${esc(p)}</option>`).join("")}
            </select>
          </label>
          ${badge(`Planning Date: ${fmtDate(planningDate)}`, "info")}
        </div>
      </div>

      <div class="kpi-grid">
        ${kpiCard({ label: "Planned SKUs (MD04)", value: String(md04Entries.length), meta: "Time-phased net requirements" })}
        ${kpiCard({ label: "Planned Orders", value: String(plannedOrders.length), meta: `Total spend ${fmtMoney(mrp.total_planned_spend, "USD")}`, tone: "accent" })}
        ${kpiCard({ label: "MRP Exceptions", value: String(exceptions.length), meta: "Expedite / Defer / Shortage / Past Due", tone: exceptions.length > 0 ? "warn" : "pass" })}
        ${kpiCard({ label: "APS Work Centers", value: String(wcLoads.length), meta: `${(aps.exceptions || []).length} capacity alerts`, tone: (aps.exceptions || []).length > 0 ? "danger" : "pass" })}
      </div>

      <!-- Branchable What-If Simulator -->
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Branchable What-If Simulation</h2>
            <div class="card-subtitle">Inject a rush customer order, supplier lead-time spike, or work-center outage without mutating live ERP state</div>
          </div>
          <div class="row">
            <span class="endpoint-pill">POST /api/mrp/what-if</span>
            ${badge("Read-Only Fork", "accent")}
          </div>
        </div>
        <div class="card-body">
          <form id="mrp-whatif-form" class="stack" style="gap: 12px;">
            <div class="form-grid mrp-whatif-grid">
              <div class="field">
                <label for="wi-name">Scenario Name</label>
                <input type="text" id="wi-name" value="Rush Order + Lead-Time Spike" required>
              </div>
              <div class="field">
                <label for="wi-part">Rush / Spike Part ID</label>
                <select id="wi-part">
                  <option value="">(None)</option>
                  ${partIds.map((pid) => `<option value="${esc(pid)}" ${pid === selectedPartId ? "selected" : ""}>${esc(pid)}</option>`).join("")}
                </select>
              </div>
              <div class="field">
                <label for="wi-qty">Rush Order Qty</label>
                <input type="number" id="wi-qty" min="0" step="1" value="12">
              </div>
              <div class="field">
                <label for="wi-date">Rush Due Date</label>
                <input type="date" id="wi-date" value="${esc(planningDate)}">
              </div>
              <div class="field">
                <label for="wi-lt">Lead-Time Spike (+days)</label>
                <input type="number" id="wi-lt" min="0" max="180" step="1" value="10">
              </div>
              <div class="field">
                <label for="wi-wc">Work Center Outage</label>
                <select id="wi-wc">
                  <option value="">None</option>
                  ${wcLoads.map((w) => `<option value="${esc(w.work_center_id)}">${esc(w.work_center_id)}</option>`).join("")}
                </select>
              </div>
            </div>
            <div class="row-between">
              <span class="muted">Requires <code>RunSimulation</code> permission under active RBAC role.</span>
              <button type="submit" class="btn btn-primary btn-sm" ${whatIfBusy ? "disabled" : ""}>
                ${whatIfBusy ? "Running Branch Diff…" : "Run What-If Branch"}
              </button>
            </div>
          </form>
        </div>
      </div>

      ${renderWhatIfDiff()}

      <!-- MD04 Stock / Requirements + Pegging -->
      <div class="grid-split-wide">
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title"><code>MD04</code> Stock / Requirements Timeline</h2>
              <div class="card-subtitle">
                ${activeMd04
                  ? `Part ${partLink(activeMd04.part_id)} · Plant ${esc(activeMd04.plant)} · LLC ${esc(activeMd04.llc)} · Safety Stock ${esc(fmtQty(activeMd04.safety_stock))}`
                  : "Select a part to inspect time-bucketed supply and demand"}
              </div>
            </div>
            <select id="mrp-part-select" aria-label="Select part for MD04">
              ${md04Entries.map(([pid, list]) => `
                <option value="${esc(pid)}" ${pid === selectedPartId ? "selected" : ""}>
                  ${esc(pid)} (${esc(list?.plant || "—")} · LLC ${esc(list?.llc ?? 0)})
                </option>
              `).join("")}
            </select>
          </div>
          <div class="card-body-flush">
            ${activeMd04?.rows?.length ? `
              <div class="table-wrap" style="max-height: 400px; overflow-y: auto;">
                <table class="data-table">
                  <thead>
                    <tr>
                      <th>Date</th>
                      <th>MRP Element</th>
                      <th>Reference</th>
                      <th class="num">Rec / Req Qty</th>
                      <th class="num">Avail Qty</th>
                      <th>Exceptions</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${activeMd04.rows.map((r) => {
                      const chg = toNum(r.change_qty, 0);
                      const avail = toNum(r.available_qty, 0);
                      const ss = toNum(activeMd04.safety_stock, 0);
                      return `
                        <tr>
                          <td class="mono">${esc(fmtDate(r.date))}</td>
                          <td>${esc(formatMd04Kind(r.kind))}</td>
                          <td class="mono">${esc(r.reference_id)}</td>
                          <td class="num mono ${chg > 0 ? "text-pass" : chg < 0 ? "text-danger" : ""}">${chg > 0 ? "+" : ""}${esc(fmtQty(r.change_qty))}</td>
                          <td class="num mono ${avail < 0 ? "text-danger" : avail < ss ? "text-warn" : ""}"><strong>${esc(fmtQty(r.available_qty))}</strong></td>
                          <td>${(r.exception_kinds || []).map((ek) => badge(fmtEnum(ek), statusTone(ek))).join(" ") || '<span class="muted">—</span>'}</td>
                        </tr>
                      `;
                    }).join("")}
                  </tbody>
                </table>
              </div>
            ` : emptyState("No MD04 rows for selected SKU")}
          </div>
        </div>

        <div class="stack">
          <div class="card">
            <div class="card-header">
              <div>
                <h2 class="card-title">Finite-Capacity APS Work-Center Loads</h2>
                <div class="card-subtitle">Peak finite &amp; unconstrained utilization across shop floor</div>
              </div>
            </div>
            <div class="card-body stack" style="gap: 11px;">
              ${wcLoads.length ? wcLoads.map((wc) => {
                const peakFin = toNum(wc.peak_finite_load_pct, 0);
                const peakUnc = toNum(wc.peak_unconstrained_load_pct, 0);
                const avgFin = toNum(wc.avg_finite_utilization_pct, 0);
                const ovDays = Number(wc.overloaded_days || 0);
                return `
                  <div class="stack" style="gap: 5px;">
                    <div class="row-between">
                      <span class="mono"><strong>${esc(wc.work_center_id)}</strong></span>
                      <div class="row">
                        <span class="mono" style="font-size: 11.5px;">Peak ${esc(fmtPct(peakFin))} · Avg ${esc(fmtPct(avgFin))}</span>
                        ${ovDays > 0 ? badge(`${ovDays}d overload`, "danger") : badge("Within cap", "pass")}
                      </div>
                    </div>
                    ${progressBar(Math.max(peakFin, peakUnc))}
                    <div class="row-between muted" style="font-size: 11px;">
                      <span>Unconstrained peak: <span class="mono">${esc(fmtPct(peakUnc))}</span></span>
                      <span>${(wc.daily_buckets || []).length} scheduled days</span>
                    </div>
                  </div>
                `;
              }).join("") : emptyState("No APS work center loads", "Work center capacity data appears when routings are scheduled.")}
            </div>
          </div>

          <div class="card">
            <div class="card-header">
              <div>
                <h2 class="card-title">Multi-Level Pegging Trace</h2>
                <div class="card-subtitle">Demand traceability from lower-level supply to Sales Order / WBS</div>
              </div>
              ${plannedOrders.length ? `
                <select id="mrp-order-select" aria-label="Filter pegging by planned order">
                  <option value="">All Pegged Orders</option>
                  ${plannedOrders.map((o) => `<option value="${esc(o.id)}" ${o.id === selectedOrderId ? "selected" : ""}>${esc(o.id)} · ${esc(o.part_id)}</option>`).join("")}
                </select>
              ` : ""}
            </div>
            <div class="card-body-flush">
              ${activePegging.length ? `
                <div class="table-wrap" style="max-height: 260px; overflow-y: auto;">
                  <table class="data-table">
                    <thead>
                      <tr>
                        <th>Planned Order</th>
                        <th>Part</th>
                        <th>Parent</th>
                        <th>Root Demand</th>
                        <th class="num">Pegged Qty</th>
                        <th>Root Due</th>
                      </tr>
                    </thead>
                    <tbody>
                      ${activePegging.slice(0, 40).map((l) => `
                        <tr>
                          <td class="mono">${esc(l.planned_order_id)}</td>
                          <td class="mono">${partLink(l.part_id)}</td>
                          <td class="mono muted">${esc(l.parent_planned_order_id || "Top")}</td>
                          <td class="mono">${badge(fmtEnum(l.root_source), "info")} ${esc(l.root_demand_id)}</td>
                          <td class="num mono">${esc(fmtQty(l.pegged_qty))}</td>
                          <td class="mono">${esc(fmtDate(l.root_due_date))}</td>
                        </tr>
                      `).join("")}
                    </tbody>
                  </table>
                </div>
              ` : emptyState("No pegging links for selection")}
            </div>
          </div>
        </div>
      </div>

      <!-- Planner Exceptions Table -->
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Actionable MRP Exceptions (${exceptions.length})</h2>
            <div class="card-subtitle">Click any exception row to jump straight to its <code>MD04</code> Stock/Requirements list</div>
          </div>
        </div>
        <div class="card-body-flush">
          ${exceptions.length ? `
            <div class="table-wrap" style="max-height: 300px; overflow-y: auto;">
              <table class="data-table">
                <thead>
                  <tr>
                    <th>Kind</th>
                    <th>Part ID</th>
                    <th>Reference</th>
                    <th>Date</th>
                    <th>Recommended</th>
                    <th class="num">Qty</th>
                    <th>Planner Action Message</th>
                  </tr>
                </thead>
                <tbody>
                  ${exceptions.map((ex) => `
                    <tr class="clickable" data-exc-part="${esc(ex.part_id)}">
                      <td>${badge(fmtEnum(ex.kind), statusTone(ex.kind))}</td>
                      <td class="mono">${partLink(ex.part_id)}</td>
                      <td class="mono">${esc(ex.reference_id)}</td>
                      <td class="mono">${esc(fmtDate(ex.date))}</td>
                      <td class="mono text-accent">${esc(fmtDate(ex.recommended_date))}</td>
                      <td class="num mono">${esc(fmtQty(ex.qty))}</td>
                      <td>${esc(ex.message)}</td>
                    </tr>
                  `).join("")}
                </tbody>
              </table>
            </div>
          ` : emptyState("Zero MRP exceptions", "All demands are covered cleanly within lead time and safety stock.")}
        </div>
      </div>
    `;

    // Wire events
    stage.querySelector("#mrp-plant-filter")?.addEventListener("change", (ev) => {
      selectedPlant = ev.target.value;
      loadMrp();
    });

    stage.querySelector("#mrp-part-select")?.addEventListener("change", (ev) => {
      selectedPartId = ev.target.value;
      render();
    });

    stage.querySelector("#mrp-order-select")?.addEventListener("change", (ev) => {
      selectedOrderId = ev.target.value;
      render();
    });

    stage.querySelectorAll("[data-exc-part]").forEach((row) => {
      row.addEventListener("click", (ev) => {
        if (ev.target?.closest?.("[data-part-360]")) return;
        selectedPartId = row.dataset.excPart;
        render();
      });
    });

    stage.querySelector("#mrp-whatif-form")?.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      whatIfBusy = true;
      whatIfError = null;
      render();
      try {
        const scenarioName = stage.querySelector("#wi-name")?.value?.trim() || "What-If Scenario";
        const rushPart = stage.querySelector("#wi-part")?.value || null;
        const rushQty = Number(stage.querySelector("#wi-qty")?.value || 0);
        const rushDueDate = stage.querySelector("#wi-date")?.value || planningDate;
        const ltDelta = Number(stage.querySelector("#wi-lt")?.value || 0);
        const outageWc = stage.querySelector("#wi-wc")?.value || null;

        const payload = {
          scenario_name: scenarioName,
          rush_part_id: rushPart || undefined,
          rush_qty: rushPart && rushQty > 0 ? rushQty : undefined,
          rush_due_date: rushPart && rushQty > 0 ? rushDueDate : undefined,
          lead_time_delta_days: ltDelta > 0 ? ltDelta : 0,
          outage_work_center: outageWc || undefined,
        };
        const res = await ctx.api.mrpWhatIf(payload);
        if (isStale()) return;
        whatIfResult = res;
        whatIfBusy = false;
        render();
      } catch (err) {
        if (isStale()) return;
        whatIfError = err;
        whatIfBusy = false;
        render();
      }
    });
  }

  await loadMrp();
}
