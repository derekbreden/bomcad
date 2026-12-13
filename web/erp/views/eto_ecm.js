// View 6: ETO Projects (PS/WBS + EVM) & 3D ECO Blast-Radius Explorer
// Live endpoints: GET /api/eto/projects + GET /api/ecm/ecos

import {
  esc,
  fmtDate,
  fmtEnum,
  fmtMm,
  fmtMm3,
  fmtMoney,
  fmtNum,
  fmtPct,
  fmtQty,
  pick,
  resolveMeshUrl,
  stockBucketLabel,
  toNum,
} from "../lib/format.js";
import {
  badge,
  bindViewerTelemetry,
  emptyState,
  errorBanner,
  kpiCard,
  partLink,
  progressBar,
  statusTone,
  viewerHostHtml,
} from "../lib/ui.js";

function formatCompactVolume(val) {
  const n = toNum(val);
  if (!Number.isFinite(n)) return { value: "—", exactMm3: "" };
  const abs = Math.abs(n);
  if (abs >= 100000) {
    const cm3 = n / 1000;
    const cm3Digits = Math.abs(cm3 - Math.round(cm3)) < 0.05 ? 0 : 1;
    const exactDigits = Math.abs(n - Math.round(n)) < 0.05 ? 0 : 1;
    return {
      value: `${cm3.toLocaleString("en-US", { minimumFractionDigits: cm3Digits, maximumFractionDigits: cm3Digits })} cm³`,
      exactMm3: fmtMm3(n, exactDigits),
    };
  }
  const digits = Math.abs(n - Math.round(n)) < 0.05 ? 0 : 1;
  return { value: fmtMm3(n, digits), exactMm3: "" };
}

function normalizeEtoProjects(raw) {
  const list = Array.isArray(raw) ? raw : (raw?.projects || raw?.eto_projects || []);
  return list.map((item) => {
    if (item && item.project) {
      return { project: item.project, evm: item.evm || item.earned_value || null };
    }
    return { project: item, evm: item?.evm || item?.earned_value || null };
  });
}

function normalizeEcos(raw) {
  if (!raw) return [];
  const sourceList = Array.isArray(raw) ? raw : Array.isArray(raw.items) ? raw.items : null;
  if (sourceList) {
    return sourceList.map((item) => {
      if (item && item.eco) {
        return {
          eco: item.eco,
          blast: item.blast_report || item.blast_radius || item.eco.blast_radius || null,
          beforeMesh: item.before_mesh_url || item.before_mesh || item.eco.before_scene?.path || "",
          afterMesh: item.after_mesh_url || item.after_mesh || item.eco.after_scene?.path || "",
        };
      }
      return {
        eco: item,
        blast: item?.blast_report || item?.blast_radius || null,
        beforeMesh: item?.before_mesh_url || item?.before_mesh || item?.before_scene?.path || "",
        afterMesh: item?.after_mesh_url || item?.after_mesh || item?.after_scene?.path || "",
      };
    });
  }
  const ecos = raw.ecos || [];
  const reports = raw.blast_reports || raw.eco_blast_reports || [];
  const meshes = raw.eco_meshes || {};
  const repById = new Map(reports.map((r) => [r.eco_id, r]));
  return ecos.map((eco) => {
    const id = eco.id;
    const m = meshes[id] || {};
    return {
      eco,
      blast: eco.blast_radius || repById.get(id) || null,
      beforeMesh: m.before_mesh_url || m.before_mesh || eco.before_scene?.path || "",
      afterMesh: m.after_mesh_url || m.after_mesh || eco.after_scene?.path || "",
    };
  });
}

function orderWbsTree(elementsMap, rootWbs) {
  const elems = Array.isArray(elementsMap) ? elementsMap : Object.values(elementsMap || {});
  const byParent = new Map();
  for (const el of elems) {
    const p = el.parent_id || "__root__";
    if (!byParent.has(p)) byParent.set(p, []);
    byParent.get(p).push(el);
  }
  for (const list of byParent.values()) {
    list.sort((a, b) => String(a.code || a.id).localeCompare(String(b.code || b.id)));
  }

  const out = [];
  const visited = new Set();
  const walk = (parentKey, depth) => {
    for (const node of byParent.get(parentKey) || []) {
      if (visited.has(node.id)) continue;
      visited.add(node.id);
      out.push({ node, depth });
      walk(node.id, depth + 1);
    }
  };
  walk("__root__", 0);
  if (rootWbs && !visited.has(rootWbs)) walk(rootWbs, 0);
  for (const el of elems) {
    if (!visited.has(el.id)) out.push({ node: el, depth: 0 });
  }
  return out;
}

export async function renderEtoEcm(stage, ctx, isStale) {
  const [etoRes, ecoRes] = await Promise.allSettled([
    ctx.api.etoProjects(),
    ctx.api.ecos(),
  ]);
  if (isStale()) return;

  const projects = etoRes.status === "fulfilled" ? normalizeEtoProjects(etoRes.value) : [];
  const ecos = ecoRes.status === "fulfilled" ? normalizeEcos(ecoRes.value) : [];

  let activeTab = projects.length ? "eto" : "eco";
  let selectedProjIdx = 0;
  let selectedEcoIdx = 0;
  let ecoViewSide = "after"; // "before" | "after"
  let mountedEcoMesh = "";

  function renderEtoSection() {
    if (etoRes.status === "rejected") {
      return errorBanner(etoRes.reason, { context: "Could not load /api/eto/projects" });
    }
    if (!projects.length) {
      return emptyState("No ETO projects found in workspace");
    }

    const entry = projects[selectedProjIdx] || projects[0];
    const p = entry.project;
    const evm = entry.evm || {};
    const ccy = p.currency || evm.currency || "USD";
    const wbsRows = orderWbsTree(p.elements, p.root_wbs);
    const bomLines = p.progressive_bom?.lines || [];
    const milestones = p.milestones || [];

    const cpi = toNum(evm.cpi);
    const spi = toNum(evm.spi);
    const marginPct = toNum(evm.forecast_margin_pct);

    return `
      <div class="stack">
        <div class="card">
          <div class="card-body row-between">
            <div class="row">
              <span class="control-label">ETO Project</span>
              <select id="eto-proj-select">
                ${projects.map((item, idx) => `
                  <option value="${idx}" ${idx === selectedProjIdx ? "selected" : ""}>
                    ${esc(item.project.id)} · ${esc(item.project.name)} (${esc(item.project.company)} / ${esc(item.project.plant)})
                  </option>
                `).join("")}
              </select>
              ${badge(fmtEnum(p.status), statusTone(p.status))}
              ${badge(`Root WBS: ${p.root_wbs}`, "info")}
            </div>
            <div class="mono muted">
              Contract ${esc(fmtMoney(p.contract_value, ccy))} · ${esc(fmtDate(p.planned_start))} → ${esc(fmtDate(p.planned_finish))}
            </div>
          </div>
        </div>

        <!-- ANSI/EIA-748 EVM Metrics -->
        <div class="kpi-grid">
          ${kpiCard({ label: "BAC (Planned Budget)", value: fmtMoney(evm.planned_budget ?? p.contract_value, ccy), meta: `Contract ${fmtMoney(p.contract_value, ccy)}` })}
          ${kpiCard({ label: "PV (Planned Value)", value: fmtMoney(evm.planned_value, ccy), meta: `As of ${fmtDate(evm.as_of)}` })}
          ${kpiCard({ label: "EV (Earned Value)", value: fmtMoney(evm.earned_value, ccy), meta: evm.percent_complete != null ? `${fmtPct(evm.percent_complete)} physical complete` : "", tone: "accent" })}
          ${kpiCard({ label: "AC (Actual Cost)", value: fmtMoney(evm.actual_cost, ccy), meta: `Committed POs: ${fmtMoney(evm.committed_po_cost, ccy)}` })}
          ${kpiCard({
            label: "CPI (Cost Perf)",
            value: Number.isFinite(cpi) ? cpi.toFixed(3) : "—",
            meta: `CV ${fmtMoney(evm.cost_variance, ccy, { signed: true })}`,
            tone: Number.isFinite(cpi) ? (cpi >= 1 ? "pass" : cpi >= 0.9 ? "warn" : "danger") : "neutral",
          })}
          ${kpiCard({
            label: "SPI (Schedule Perf)",
            value: Number.isFinite(spi) ? spi.toFixed(3) : "—",
            meta: `SV ${fmtMoney(evm.schedule_variance, ccy, { signed: true })}`,
            tone: Number.isFinite(spi) ? (spi >= 1 ? "pass" : spi >= 0.9 ? "warn" : "danger") : "neutral",
          })}
          ${kpiCard({ label: "EAC (Forecast Cost)", value: fmtMoney(evm.eac, ccy), meta: `VAC ${fmtMoney(evm.vac, ccy, { signed: true })}` })}
          ${kpiCard({
            label: "Forecast Margin",
            value: Number.isFinite(marginPct) ? fmtPct(marginPct) : fmtMoney(evm.forecast_margin, ccy),
            meta: evm.forecast_margin != null ? fmtMoney(evm.forecast_margin, ccy) : `Billed ${fmtMoney(evm.billed_revenue, ccy)}`,
            tone: Number.isFinite(marginPct) && marginPct >= 20 ? "pass" : "warn",
          })}
        </div>

        <!-- WBS Hierarchy Table -->
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Work Breakdown Structure (PS / WBS Hierarchy)</h2>
              <div class="card-subtitle">${wbsRows.length} WBS elements · Customer ${esc(p.customer_id)}</div>
            </div>
          </div>
          <div class="card-body-flush">
            <div class="table-wrap">
              <table class="data-table">
                <thead>
                  <tr>
                    <th>WBS Element</th>
                    <th>Phase</th>
                    <th>Status</th>
                    <th>Window</th>
                    <th class="num">Budget</th>
                    <th class="num">Committed PO</th>
                    <th class="num">Actual Cost</th>
                    <th style="min-width: 120px;">% Complete</th>
                  </tr>
                </thead>
                <tbody>
                  ${wbsRows.map(({ node, depth }) => {
                    const pct = toNum(node.percent_complete, 0);
                    return `
                      <tr>
                        <td>
                          <div style="padding-left: ${depth * 18}px;">
                            <span class="mono"><strong>${esc(node.code || node.id)}</strong></span>
                            <span style="margin-left: 6px;">${esc(node.name)}</span>
                          </div>
                        </td>
                        <td>${badge(fmtEnum(node.phase), "neutral")}</td>
                        <td>${badge(fmtEnum(node.status), statusTone(node.status))}</td>
                        <td class="mono muted">${esc(fmtDate(node.planned_start))} → ${esc(fmtDate(node.planned_finish))}</td>
                        <td class="num mono">${esc(fmtMoney(node.planned_budget, ccy))}</td>
                        <td class="num mono">${esc(fmtMoney(node.committed_po_cost, ccy))}</td>
                        <td class="num mono">${esc(fmtMoney(node.actual_cost, ccy))}</td>
                        <td>
                          <div class="row" style="gap: 6px;">
                            <div style="flex: 1;">${progressBar(pct, { warnAt: 101, dangerAt: 101 })}</div>
                            <span class="mono" style="font-size: 11px; width: 38px; text-align: right;">${fmtPct(pct, 0)}</span>
                          </div>
                        </td>
                      </tr>
                    `;
                  }).join("")}
                </tbody>
              </table>
            </div>
          </div>
        </div>

        <!-- Progressive BOM & Q-Stock Tracking -->
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Progressive BOM Maturity &amp; Project Q-Stock (<code>1330</code>)</h2>
              <div class="card-subtitle">Long-lead procurement released early into Q-Stock prior to final mechanical CAD freeze</div>
            </div>
            <div class="row">
              ${badge(`${bomLines.filter((l) => String(l.maturity).includes("provisional")).length} Provisional Long-Lead`, "warn")}
              ${badge(`${bomLines.filter((l) => String(l.maturity).includes("frozen")).length} Engineered Frozen`, "pass")}
            </div>
          </div>
          <div class="card-body-flush">
            ${bomLines.length ? `
              <div class="table-wrap">
                <table class="data-table">
                  <thead>
                    <tr>
                      <th>Line</th>
                      <th>Part ID</th>
                      <th>Description</th>
                      <th>WBS</th>
                      <th>Maturity</th>
                      <th class="num">Req Qty</th>
                      <th class="num">Released PO</th>
                      <th class="num">Q-Stock Rec'd</th>
                      <th>Git Freeze</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${bomLines.map((l) => {
                      const mat = String(l.maturity || "");
                      const matTone = mat.includes("frozen") ? "pass" : mat.includes("provisional") ? "warn" : "neutral";
                      return `
                        <tr>
                          <td class="mono muted">${esc(l.line_no)}</td>
                          <td class="mono">${partLink(l.part_id)}</td>
                          <td>${esc(l.description)}</td>
                          <td class="mono">${esc(l.wbs_id)}</td>
                          <td>${badge(fmtEnum(l.maturity), matTone)}</td>
                          <td class="num mono">${esc(fmtQty(l.qty))}</td>
                          <td class="num mono">${l.released_po_id ? `${esc(l.released_po_id)} (${esc(fmtQty(l.released_qty))})` : "—"}</td>
                          <td class="num mono text-info"><strong>${esc(fmtQty(l.received_q_stock_qty))}</strong></td>
                          <td class="mono muted">${l.frozen_git_commit ? esc(String(l.frozen_git_commit).slice(0, 8)) : "Pending"}</td>
                        </tr>
                      `;
                    }).join("")}
                  </tbody>
                </table>
              </div>
            ` : emptyState("No progressive BOM lines on this project")}
          </div>
        </div>

        <!-- Billing Milestones -->
        ${milestones.length ? `
          <div class="card">
            <div class="card-header">
              <h2 class="card-title">Commercial Billing Milestones</h2>
              <span class="muted">Deferred Rev: <span class="mono">${esc(fmtMoney(evm.deferred_revenue, ccy))}</span></span>
            </div>
            <div class="card-body-flush">
              <div class="table-wrap">
                <table class="data-table">
                  <thead>
                    <tr>
                      <th>Milestone</th>
                      <th>WBS</th>
                      <th>Recognition Mode</th>
                      <th>Target Date</th>
                      <th class="num">%</th>
                      <th class="num">Amount</th>
                      <th>Status</th>
                      <th>Invoice</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${milestones.map((m) => `
                      <tr>
                        <td><strong>${esc(m.name)}</strong> <span class="mono muted">${esc(m.milestone_id)}</span></td>
                        <td class="mono">${esc(m.wbs_id)}</td>
                        <td>${badge(fmtEnum(m.recognition_mode), "info")}</td>
                        <td class="mono">${esc(fmtDate(m.target_date))}</td>
                        <td class="num mono">${esc(fmtPct(m.billing_pct, 0))}</td>
                        <td class="num mono"><strong>${esc(fmtMoney(m.amount, ccy))}</strong></td>
                        <td>${badge(fmtEnum(m.status), statusTone(m.status))}</td>
                        <td class="mono">${esc(m.invoice_id || "—")}</td>
                      </tr>
                    `).join("")}
                  </tbody>
                </table>
              </div>
            </div>
          </div>
        ` : ""}
      </div>
    `;
  }

  function renderEcoSection() {
    if (ecoRes.status === "rejected") {
      return errorBanner(ecoRes.reason, { context: "Could not load /api/ecm/ecos" });
    }
    if (!ecos.length) {
      return emptyState("No Engineering Change Orders found");
    }

    const entry = ecos[selectedEcoIdx] || ecos[0];
    const eco = entry.eco;
    const blast = entry.blast || {};
    const geom = blast.geometry || null;
    const fin = blast.financial_impact || {};
    const bomDiff = blast.bom_diff || {};
    const ccy = fin.currency || eco.currency || "USD";
    const activeMesh = resolveMeshUrl(ecoViewSide === "before" ? entry.beforeMesh : entry.afterMesh);
    const affectedStock = blast.affected_stock || [];
    const affectedPos = blast.affected_po_lines || [];
    const affectedWos = blast.affected_work_orders || [];

    return `
      <div class="stack">
        <div class="card">
          <div class="card-body row-between">
            <div class="row">
              <span class="control-label">ECO</span>
              <select id="eco-select">
                ${ecos.map((item, idx) => `
                  <option value="${idx}" ${idx === selectedEcoIdx ? "selected" : ""}>
                    ${esc(item.eco.id)} · ${esc(item.eco.title)} (${esc(item.eco.part_id)} Rev ${esc(item.eco.from_rev)} → ${esc(item.eco.to_rev)})
                  </option>
                `).join("")}
              </select>
              ${badge(fmtEnum(eco.status), statusTone(eco.status))}
              ${badge(fmtEnum(eco.reason), eco.reason === "safety" || eco.reason === "quality_defect" ? "danger" : "info")}
              ${badge(fmtEnum(eco.interchangeability), statusTone(eco.interchangeability))}
              ${eco.part_id ? `<span class="mono" style="font-size: 12px;">Part: ${partLink(eco.part_id)}</span>` : ""}
            </div>
            <div class="segmented" role="group" aria-label="Before or after 3D CAD mesh">
              <button type="button" class="${ecoViewSide === "before" ? "active" : ""}" data-eco-side="before">
                Before (Rev ${esc(eco.from_rev)})
              </button>
              <button type="button" class="${ecoViewSide === "after" ? "active" : ""}" data-eco-side="after">
                After (Rev ${esc(eco.to_rev)})
              </button>
            </div>
          </div>
        </div>

        <div class="grid-split-wide">
          <div class="stack">
            ${viewerHostHtml({
              id: "eco-viewer",
              src: activeMesh,
              mode: "select",
              height: 410,
              theme: ctx.theme,
              subtitle: `Viewing ${ecoViewSide === "before" ? `BEFORE Rev ${eco.from_rev}` : `AFTER Rev ${eco.to_rev}`} · Real bomcad-compare mesh diff`,
            })}
          </div>

          <div class="stack">
            <!-- Real bomcad-compare 3D delta -->
            <div class="card">
              <div class="card-header">
                <div>
                  <h2 class="card-title">Real <code>bomcad-compare</code> 3D Geometric Delta</h2>
                  <div class="card-subtitle">${esc(geom?.summary_text || eco.description || "")}</div>
                </div>
                ${geom ? badge(geom.shape_changed ? "Shape Changed" : "No Shape Change", geom.shape_changed ? "warn" : "pass") : ""}
              </div>
              <div class="card-body stack" style="gap: 10px;">
                ${geom ? (() => {
                  const addedVol = formatCompactVolume(geom.added_mm3);
                  const removedVol = formatCompactVolume(geom.removed_mm3);
                  const addedMeta = [
                    addedVol.exactMm3,
                    `${geom.added_count ?? 0} added solids`,
                  ].filter(Boolean).join(" · ");
                  const removedMeta = [
                    removedVol.exactMm3,
                    `${geom.removed_count ?? 0} removed solids`,
                  ].filter(Boolean).join(" · ");
                  return `
                  <div class="grid-3 eco-delta-grid">
                    ${kpiCard({ label: "Added Volume", value: addedVol.value, meta: addedMeta, tone: "info" })}
                    ${kpiCard({ label: "Removed Volume", value: removedVol.value, meta: removedMeta, tone: "warn" })}
                    ${kpiCard({ label: "Max Displacement", value: fmtMm(geom.moved_mm), meta: `Surface dev ${fmtMm(geom.surface_moved_mm)}`, tone: toNum(geom.moved_mm, 0) > 0 ? "danger" : "pass" })}
                  </div>
                  <div class="row" style="gap: 6px;">
                    ${(geom.changed_solids || []).map((s) => badge(`Changed: ${s}`, "warn")).join("")}
                    ${(geom.moved_solids || []).map((s) => badge(`Moved: ${s}`, "info")).join("")}
                    ${(geom.added_solids || []).map((s) => badge(`Added: ${s}`, "pass")).join("")}
                    ${(geom.removed_solids || []).map((s) => badge(`Removed: ${s}`, "danger")).join("")}
                  </div>
                `;
                })() : emptyState("No 3D geometry comparison attached to this ECO")}
              </div>
            </div>

            <!-- Financial Blast Radius -->
            <div class="card">
              <div class="card-header">
                <h2 class="card-title">ECO Financial Blast Radius (${esc(ccy)})</h2>
                ${eco.wbs_id ? badge(`WBS ${eco.wbs_id}`, "info") : ""}
              </div>
              <div class="card-body">
                <div class="grid-2">
                  ${kpiCard({ label: "Total Exposure", value: fmtMoney(fin.total_financial_exposure, ccy), meta: `Transition cost ${fmtMoney(fin.total_transition_cost, ccy)}`, tone: "danger" })}
                  ${kpiCard({ label: "Scrap Write-Off", value: fmtMoney(fin.scrap_writeoff, ccy), meta: `Rework ${fmtMoney(fin.rework_cost, ccy)}`, tone: toNum(fin.scrap_writeoff, 0) > 0 ? "danger" : "pass" })}
                  ${kpiCard({ label: "Open PO Exposure", value: fmtMoney(fin.po_exposure, ccy), meta: `Amend Δ ${fmtMoney(fin.po_amendment_cost_delta, ccy, { signed: true })}`, tone: "warn" })}
                  ${kpiCard({ label: "Unit Cost Delta", value: fmtMoney(fin.unit_cost_delta, ccy, { signed: true }), meta: `BOM Δ ${fmtMoney(bomDiff.bom_cost_delta, ccy, { signed: true })}` })}
                </div>
              </div>
            </div>
          </div>
        </div>

        <!-- Affected Stock / Q-Stock Disposition -->
        <div class="card">
          <div class="card-header">
            <h2 class="card-title">Affected Stock &amp; Q-Stock Dispositions (${affectedStock.length})</h2>
          </div>
          <div class="card-body-flush">
            ${affectedStock.length ? `
              <div class="table-wrap">
                <table class="data-table">
                  <thead>
                    <tr>
                      <th>Plant / SLoc</th>
                      <th>Part</th>
                      <th>Bucket</th>
                      <th class="num">On Hand</th>
                      <th class="num">Book Value</th>
                      <th>Disposition</th>
                      <th class="num">Scrap / Rework</th>
                      <th>Rationale</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${affectedStock.map((s) => `
                      <tr>
                        <td class="mono">${esc(s.plant)} / ${esc(s.storage_location)}</td>
                        <td class="mono">${partLink(s.part_id)}</td>
                        <td>${badge(stockBucketLabel(s.bucket), "info")}</td>
                        <td class="num mono">${esc(fmtQty(s.on_hand_qty, s.unit))}</td>
                        <td class="num mono">${esc(fmtMoney(s.inventory_value, s.currency || ccy))}</td>
                        <td>${badge(fmtEnum(s.recommended_disposition), statusTone(s.recommended_disposition))}</td>
                        <td class="num mono">${esc(fmtMoney(toNum(s.scrap_writeoff, 0) + toNum(s.rework_cost, 0), s.currency || ccy))}</td>
                        <td>${esc(s.rationale)}</td>
                      </tr>
                    `).join("")}
                  </tbody>
                </table>
              </div>
            ` : emptyState("No affected warehouse stock lots")}
          </div>
        </div>

        <!-- Affected PO Lines & Work Orders -->
        <div class="grid-2">
          <div class="card">
            <div class="card-header">
              <h2 class="card-title">Affected Open Purchase Orders (${affectedPos.length})</h2>
            </div>
            <div class="card-body-flush">
              ${affectedPos.length ? `
                <div class="table-wrap">
                  <table class="data-table">
                    <thead>
                      <tr><th>PO / Line</th><th>Part</th><th class="num">Open Qty</th><th class="num">Exposure</th><th>Disposition</th></tr>
                    </thead>
                    <tbody>
                      ${affectedPos.map((po) => `
                        <tr>
                          <td class="mono"><strong>${esc(po.po_id)}</strong> #${esc(po.line_no)}</td>
                          <td class="mono">${partLink(po.part_id)}</td>
                          <td class="num mono">${esc(fmtQty(po.open_qty, po.unit))}</td>
                          <td class="num mono">${esc(fmtMoney(po.open_exposure, po.functional_currency || ccy))}</td>
                          <td>${badge(fmtEnum(po.recommended_disposition), statusTone(po.recommended_disposition))}</td>
                        </tr>
                      `).join("")}
                    </tbody>
                  </table>
                </div>
              ` : emptyState("No affected open PO lines")}
            </div>
          </div>

          <div class="card">
            <div class="card-header">
              <h2 class="card-title">Affected In-Flight WIP Work Orders (${affectedWos.length})</h2>
            </div>
            <div class="card-body-flush">
              ${affectedWos.length ? `
                <div class="table-wrap">
                  <table class="data-table">
                    <thead>
                      <tr><th>Work Order</th><th>Part / Rev</th><th class="num">Rem Qty</th><th class="num">WIP Val</th><th>Disposition</th></tr>
                    </thead>
                    <tbody>
                      ${affectedWos.map((wo) => `
                        <tr>
                          <td class="mono"><strong>${esc(wo.work_order_id)}</strong></td>
                          <td class="mono">${partLink(wo.part_id)} <span class="muted">Rev ${esc(wo.current_revision)}</span></td>
                          <td class="num mono">${esc(fmtQty(wo.remaining_qty))}</td>
                          <td class="num mono">${esc(fmtMoney(wo.wip_balance, wo.currency || ccy))}</td>
                          <td>${badge(fmtEnum(wo.recommended_disposition), statusTone(wo.recommended_disposition))}</td>
                        </tr>
                      `).join("")}
                    </tbody>
                  </table>
                </div>
              ` : emptyState("No affected in-flight work orders")}
            </div>
          </div>
        </div>
      </div>
    `;
  }

  function render() {
    stage.innerHTML = `
      <div class="view-header">
        <div>
          <h1 class="view-title">ETO Projects (PS / WBS) &amp; 3D ECO Blast Radius</h1>
          <p class="view-subtitle">
            Engineer-to-Order WBS execution with progressive Q-Stock BOMs, ANSI/EIA-748 EVM, and live <code>bomcad-compare</code> 3D ECO financial impact
          </p>
        </div>
        <div class="view-actions">
          <div class="segmented" role="tablist">
            <button type="button" class="${activeTab === "eto" ? "active" : ""}" data-ee-tab="eto">
              ETO Projects (${projects.length})
            </button>
            <button type="button" class="${activeTab === "eco" ? "active" : ""}" data-ee-tab="eco">
              3D ECO Blast Radius (${ecos.length})
            </button>
          </div>
        </div>
      </div>

      ${activeTab === "eto" ? renderEtoSection() : renderEcoSection()}
    `;

    stage.querySelectorAll("[data-ee-tab]").forEach((btn) => {
      btn.addEventListener("click", () => {
        activeTab = btn.dataset.eeTab;
        mountedEcoMesh = "";
        render();
      });
    });

    stage.querySelector("#eto-proj-select")?.addEventListener("change", (ev) => {
      selectedProjIdx = Number(ev.target.value);
      render();
    });

    stage.querySelector("#eco-select")?.addEventListener("change", (ev) => {
      selectedEcoIdx = Number(ev.target.value);
      mountedEcoMesh = "";
      render();
    });

    const viewer = stage.querySelector("#eco-viewer");
    const facts = stage.querySelector("#eco-viewer-facts");
    if (viewer) {
      bindViewerTelemetry(viewer, facts);
      mountedEcoMesh = viewer.getAttribute("src") || "";
    }

    stage.querySelectorAll("[data-eco-side]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const nextSide = btn.dataset.ecoSide;
        if (nextSide === ecoViewSide) return;
        ecoViewSide = nextSide;
        const entry = ecos[selectedEcoIdx] || ecos[0];
        const nextMesh = resolveMeshUrl(ecoViewSide === "before" ? entry?.beforeMesh : entry?.afterMesh);
        if (viewer && nextMesh && nextMesh !== mountedEcoMesh) {
          mountedEcoMesh = nextMesh;
          stage.querySelectorAll("[data-eco-side]").forEach((b) =>
            b.classList.toggle("active", b.dataset.ecoSide === ecoViewSide),
          );
          if (facts) {
            facts.classList.remove("text-danger");
            facts.textContent = `Switching to ${ecoViewSide.toUpperCase()} (${nextMesh})…`;
          }
          viewer.setAttribute("src", nextMesh);
        } else {
          render();
        }
      });
    });
  }

  render();
}
