// View 10: Touch-Friendly 3D Shop-Floor MES Kiosk
// Live endpoints:
//   GET  /api/mes/stations
//   POST /api/mes/operation
//   POST /api/mes/genealogy
//   POST /api/mes/qa
//   GET  /api/docs/pdf/traveler

import {
  esc,
  fmtClockSeconds,
  fmtDate,
  fmtEnum,
  fmtMm,
  fmtMm3,
  fmtNum,
  fmtPct,
  fmtQty,
  resolveMeshUrl,
  toNum,
} from "../lib/format.js";
import {
  badge,
  banner,
  bindViewerTelemetry,
  emptyState,
  errorBanner,
  kpiCard,
  statusTone,
  viewerHostHtml,
} from "../lib/ui.js";

const PREFERRED_STATION_ORDER = ["STN-US-ASSY-01", "STN-DE-WIND-01", "STN-MX-HARN-01"];

function normalizeMesPayload(raw) {
  if (!raw || typeof raw !== "object") {
    return { stations: [], dispatchItems: [], overlays: [], executions: [], gates: [], genealogyLinks: [], frozenAsBuilt: [], eventCount: 0 };
  }
  const src = raw.mes || raw;
  const rawStations = Array.isArray(src) ? src : (src.stations || []);
  const dispatchItems = [];
  const overlays = [];
  const executions = [];
  const gates = Array.isArray(src.gates) ? src.gates : [];
  const genealogyLinks = Array.isArray(src.genealogy_links || src.genealogy) ? (src.genealogy_links || src.genealogy) : [];
  const frozenAsBuilt = Array.isArray(src.frozen_as_built) ? src.frozen_as_built : [];

  if (Array.isArray(src.dispatch_items || src.dispatch_queue || src.queue)) {
    for (const entry of (src.dispatch_items || src.dispatch_queue || src.queue)) {
      if (entry && entry.item) {
        dispatchItems.push({
          station_id: entry.station_id,
          mesh_url: entry.mesh_url,
          ...entry.item,
        });
      } else if (entry) {
        dispatchItems.push(entry);
      }
    }
  }
  if (Array.isArray(src.clearance_overlays || src.overlays)) {
    for (const ov of (src.clearance_overlays || src.overlays)) {
      if (ov) overlays.push(ov);
    }
  }
  if (Array.isArray(src.executions)) {
    for (const ex of src.executions) {
      if (ex) executions.push(ex);
    }
  }

  // Handle exact `crates/server/src/phase2_routes.rs` shape:
  // `{ station: MesStation, dispatch_queue: [{ item, mesh_url, clearance_overlay }], executions }`
  // as well as flat station objects.
  const stations = rawStations.map((entry) => {
    const st = entry?.station && typeof entry.station === "object" ? entry.station : entry;
    const sid = st?.station_id || st?.id || "";
    const nestedQueue = entry?.dispatch_queue || entry?.queue || entry?.dispatch_items || st?.queue || st?.dispatch_queue || [];
    for (const q of nestedQueue) {
      const inner = q?.item && typeof q.item === "object" ? q.item : q;
      if (!inner) continue;
      const item = {
        station_id: sid,
        mesh_url: q?.mesh_url || inner.mesh_url || inner.scene_mesh_filename || inner.scene_mesh_path || "",
        ...inner,
      };
      const dup = dispatchItems.some(
        (d) =>
          d.station_id === item.station_id &&
          d.work_order_id === item.work_order_id &&
          Number(d.routing_step_seq ?? d.operation_seq) === Number(item.routing_step_seq ?? item.operation_seq),
      );
      if (!dup) dispatchItems.push(item);

      if (q?.clearance_overlay || q?.overlay) {
        overlays.push({
          station_id: sid,
          work_order_id: item.work_order_id,
          routing_step_seq: item.routing_step_seq ?? item.operation_seq ?? 10,
          scene_mesh_filename: item.mesh_url || item.scene_mesh_filename || item.scene_mesh_path || "",
          overlay: q.clearance_overlay || q.overlay,
        });
      }
    }
    if (entry?.clearance_overlay || st?.clearance_overlay || st?.overlay) {
      overlays.push({
        station_id: sid,
        work_order_id: st?.active_work_order || "",
        routing_step_seq: st?.active_operation_seq || 10,
        scene_mesh_filename: st?.mesh_url || st?.scene_mesh_filename || "",
        overlay: entry?.clearance_overlay || st?.clearance_overlay || st?.overlay,
      });
    }
    const nestedExecs = entry?.executions || st?.executions || [];
    for (const ex of nestedExecs) {
      if (!ex) continue;
      const dup = executions.some(
        (e) =>
          e.work_order_id === ex.work_order_id &&
          Number(e.routing_step_seq) === Number(ex.routing_step_seq) &&
          (e.parent_serial || "") === (ex.parent_serial || ""),
      );
      if (!dup) executions.push(ex);
    }
    return { ...st, station_id: sid };
  });

  stations.sort((a, b) => {
    const ia = PREFERRED_STATION_ORDER.indexOf(a.station_id);
    const ib = PREFERRED_STATION_ORDER.indexOf(b.station_id);
    if (ia !== -1 && ib !== -1) return ia - ib;
    if (ia !== -1) return -1;
    if (ib !== -1) return 1;
    return String(a.station_id).localeCompare(String(b.station_id));
  });

  return {
    stations,
    dispatchItems,
    overlays,
    executions,
    gates,
    genealogyLinks,
    frozenAsBuilt,
    eventCount: src.mes_event_count ?? src.event_count ?? 0,
  };
}

function formatChildLotSerial(val) {
  if (!val) return "—";
  if (typeof val === "string") return val;
  if (typeof val === "object") {
    if (val.lot_id && val.serial_no) return `LOT ${val.lot_id} · SN ${val.serial_no}`;
    if (val.serial_no) return `SN ${val.serial_no}`;
    if (val.lot_id) return `LOT ${val.lot_id}`;
  }
  return String(val);
}

function gateInfo(gate) {
  if (!gate) return { blocked: false, unlocked: false, label: "Pending QA", ncrId: "" };
  if (typeof gate === "string") {
    const low = gate.toLowerCase();
    if (low.includes("blocked") || low.includes("ncr") || low.includes("reject")) {
      return { blocked: true, unlocked: false, label: fmtEnum(gate), ncrId: "" };
    }
    if (low.includes("unlock") || low.includes("pass")) {
      return { blocked: false, unlocked: true, label: fmtEnum(gate), ncrId: "" };
    }
    return { blocked: false, unlocked: false, label: fmtEnum(gate), ncrId: "" };
  }
  if (typeof gate === "object") {
    if ("blocked_by_ncr" in gate) {
      return { blocked: true, unlocked: false, label: `Blocked by NCR (${gate.blocked_by_ncr})`, ncrId: String(gate.blocked_by_ncr) };
    }
    if ("rejected_by_mrb" in gate) {
      return { blocked: true, unlocked: false, label: `Rejected by MRB (${gate.rejected_by_mrb?.ncr_id || ""})`, ncrId: String(gate.rejected_by_mrb?.ncr_id || "") };
    }
    if ("unlocked" in gate) {
      return { blocked: false, unlocked: true, label: "QA Passed — Unlocked", ncrId: "" };
    }
    if ("unlocked_by_mrb" in gate) {
      return { blocked: false, unlocked: true, label: `MRB Unlocked (${gate.unlocked_by_mrb?.ncr_id || ""})`, ncrId: "" };
    }
  }
  return { blocked: false, unlocked: false, label: fmtEnum(gate), ncrId: "" };
}

function computeElapsedSeconds(execution) {
  if (!execution) return 0;
  const intervals = Array.isArray(execution.intervals) ? execution.intervals : [];
  if (intervals.length) {
    let totalMs = 0;
    const now = Date.now();
    for (const iv of intervals) {
      const start = Date.parse(iv.started_at);
      if (!Number.isFinite(start)) continue;
      const end = iv.ended_at ? Date.parse(iv.ended_at) : (String(execution.status).toLowerCase() === "running" ? now : start);
      if (Number.isFinite(end) && end > start) {
        totalMs += end - start;
      }
    }
    if (totalMs > 0) return Math.floor(totalMs / 1000);
  }
  const actualMin = toNum(execution.actual_labor_minutes, NaN);
  if (Number.isFinite(actualMin) && actualMin > 0) {
    return Math.floor(actualMin * 60);
  }
  if (String(execution.status).toLowerCase() === "running" && execution.started_at) {
    const start = Date.parse(execution.started_at);
    if (Number.isFinite(start)) return Math.max(0, Math.floor((Date.now() - start) / 1000));
  }
  return 0;
}

function normalizeLight(item) {
  const raw = String(item?.traffic_light || item?.light || item?.status || "").toLowerCase();
  if (raw === "red" || raw === "fail" || raw === "clash" || raw === "cuts") return "red";
  if (raw === "amber" || raw === "warn" || raw === "warning" || raw === "tight" || raw === "loose") return "amber";
  if (raw === "green" || raw === "pass" || raw === "fits" || raw === "ok") return "green";
  if (item?.passed === false) return "red";
  return "green";
}

export async function renderMes(stage, ctx, isStale) {
  let mesData = null;
  let loadError = null;
  let selectedStationId = "";
  let selectedQueueKey = "";
  let lastMeshUrl = "";
  let opBusy = false;
  let opResultBanner = "";
  let genBusy = false;
  let genResultBanner = "";
  let qaBusy = false;
  let qaOutcome = null;
  let qaError = null;

  let opForm = {
    parent_serial: "",
    pause_reason: "Tooling / fixture check",
    good_qty: "1",
    scrap_qty: "0",
  };

  let genForm = {
    parent_serial: "",
    component_part: "",
    child_lot_or_serial: "",
    qty: "1",
    solid_name: "",
  };

  let qaForm = {
    parent_serial: "",
    characteristic: "housing_bore_diameter_mm",
    measured_value: "",
    unit: "mm",
  };

  async function fetchMesData() {
    const raw = await ctx.api.mesStations();
    if (isStale()) return false;
    mesData = normalizeMesPayload(raw);
    if (!selectedStationId || !mesData.stations.some((s) => s.station_id === selectedStationId)) {
      selectedStationId = mesData.stations[0]?.station_id || "";
    }
    syncSelectionDefaults();
    return true;
  }

  function stationQueue(stationId) {
    return (mesData?.dispatchItems || []).filter((item) => !item.station_id || item.station_id === stationId);
  }

  function queueItemKey(item) {
    if (!item) return "";
    return `${item.station_id || ""}::${item.work_order_id || ""}::${item.routing_step_seq ?? item.operation_seq ?? 10}`;
  }

  function activeStation() {
    return (mesData?.stations || []).find((s) => s.station_id === selectedStationId) || mesData?.stations?.[0] || null;
  }

  function activeQueueItem() {
    const q = stationQueue(selectedStationId);
    const exact = q.find((item) => queueItemKey(item) === selectedQueueKey);
    if (exact) return exact;
    return q[0] || null;
  }

  function activeExecution(item) {
    if (!item || !mesData) return null;
    const seq = Number(item.routing_step_seq ?? item.operation_seq ?? 10);
    return (
      mesData.executions.find(
        (ex) => ex.work_order_id === item.work_order_id && Number(ex.routing_step_seq ?? ex.operation_seq) === seq,
      ) ||
      mesData.executions.find((ex) => ex.station_id === selectedStationId && ex.work_order_id === item.work_order_id) ||
      null
    );
  }

  function activeOverlayRecord(item) {
    if (!mesData) return null;
    const seq = Number(item?.routing_step_seq ?? item?.operation_seq ?? 10);
    return (
      mesData.overlays.find(
        (ov) =>
          ov.station_id === selectedStationId &&
          (!item?.work_order_id || ov.work_order_id === item.work_order_id) &&
          Number(ov.routing_step_seq ?? ov.operation_seq ?? seq) === seq,
      ) ||
      mesData.overlays.find((ov) => ov.station_id === selectedStationId) ||
      mesData.overlays[0] ||
      null
    );
  }

  function syncSelectionDefaults() {
    const q = stationQueue(selectedStationId);
    const cur = q.find((i) => queueItemKey(i) === selectedQueueKey) || q[0] || null;
    selectedQueueKey = cur ? queueItemKey(cur) : "";
    if (!cur) return;

    const ex = activeExecution(cur);
    const linksForWo = (mesData?.genealogyLinks || []).filter((l) => l.work_order_id === cur.work_order_id);
    const inferredSerial =
      ex?.parent_serial ||
      linksForWo[0]?.parent_serial ||
      `SN-${cur.work_order_id}-001`;

    if (!opForm.parent_serial || !opForm.parent_serial.includes(cur.work_order_id)) {
      opForm.parent_serial = inferredSerial;
    }
    if (!genForm.parent_serial || !genForm.parent_serial.includes(cur.work_order_id)) {
      genForm.parent_serial = inferredSerial;
    }
    if (!qaForm.parent_serial || !qaForm.parent_serial.includes(cur.work_order_id)) {
      qaForm.parent_serial = inferredSerial;
    }
    if (!genForm.solid_name && cur.highlight_solids?.length) {
      genForm.solid_name = cur.highlight_solids[0];
    }
    if (!genForm.component_part && linksForWo.length) {
      genForm.component_part = linksForWo[0].component_part || "";
    }
  }

  try {
    await fetchMesData();
  } catch (err) {
    loadError = err;
  }
  if (isStale()) return;

  if (loadError) {
    stage.innerHTML = errorBanner(loadError, { context: "Could not load /api/mes/stations" });
    return;
  }

  function renderStationSelectorHtml() {
    const stations = mesData?.stations || [];
    if (!stations.length) {
      return emptyState("No shop-floor MES stations registered", "GET /api/mes/stations returned an empty station list.");
    }
    return `
      <div class="kiosk-station-grid">
        ${stations.map((st) => {
          const isSel = st.station_id === selectedStationId;
          const qCount = stationQueue(st.station_id).length;
          return `
            <button type="button" class="kiosk-station-btn ${isSel ? "active" : ""}" data-mes-station="${esc(st.station_id)}">
              <div class="row-between" style="width: 100%;">
                <strong class="mono" style="font-size: 13.5px;">${esc(st.station_id)}</strong>
                ${badge(`${qCount} queued`, isSel ? "accent" : "neutral")}
              </div>
              <div style="font-size: 12.5px; font-weight: 500;">${esc(st.display_name || st.name || st.station_id)}</div>
              <div class="mono muted" style="font-size: 11px;">
                ${esc(st.plant || "")} · WC ${esc(st.work_center_id || "—")}
                ${st.active_operator ? ` · Op ${esc(st.active_operator)}` : ""}
              </div>
            </button>
          `;
        }).join("")}
      </div>
    `;
  }

  function renderQueueHtml() {
    const q = stationQueue(selectedStationId);
    const active = activeQueueItem();
    if (!q.length) {
      return emptyState("No active Work Orders queued at this station", `Select another station or dispatch routing steps to ${selectedStationId}.`);
    }
    return `
      <div class="table-wrap">
        <table class="data-table">
          <thead>
            <tr>
              <th>Work Order / Part</th>
              <th>Step &amp; Operation</th>
              <th class="num">Qty</th>
              <th>Priority</th>
              <th>Due Date</th>
              <th class="num">Target (min)</th>
              <th>Status</th>
            </tr>
          </thead>
          <tbody>
            ${q.map((item) => {
              const key = queueItemKey(item);
              const isSel = active && key === queueItemKey(active);
              const ex = activeExecution(item);
              const status = ex?.status || item.status || "queued";
              const targetTotal = toNum(item.setup_target_minutes, 0) + toNum(item.run_target_minutes, 0);
              return `
                <tr class="clickable ${isSel ? "selected" : ""}" data-mes-queue="${esc(key)}" style="height: 46px;">
                  <td class="mono">
                    <div><strong>${esc(item.work_order_id)}</strong></div>
                    <div class="muted" style="font-size: 11px;">${esc(item.part_id)} rev ${esc(item.revision || "A")}</div>
                  </td>
                  <td>
                    <div><span class="mono">Op ${esc(item.routing_step_seq ?? item.operation_seq ?? 10)}</span> · <strong>${esc(item.operation_description || "Operation")}</strong></div>
                    ${item.highlight_solids?.length ? `<div class="mono muted" style="font-size: 11px;">3D Solids: ${esc(item.highlight_solids.join(", "))}</div>` : ""}
                  </td>
                  <td class="num mono">${esc(fmtQty(item.qty))}</td>
                  <td>${badge(fmtEnum(item.priority || "normal"), statusTone(item.priority || "normal"))}</td>
                  <td class="mono">${esc(fmtDate(item.due_date))}</td>
                  <td class="num mono">${esc(fmtNum(targetTotal, 1))}</td>
                  <td>${badge(fmtEnum(status), statusTone(status))}</td>
                </tr>
              `;
            }).join("")}
          </tbody>
        </table>
      </div>
    `;
  }

  function renderTimerHtml() {
    const item = activeQueueItem();
    const st = activeStation();
    const ex = activeExecution(item);
    const status = String(ex?.status || item?.status || "queued").toLowerCase();
    const fallbackGate = (mesData?.gates || []).find(
      (g) => g.work_order_id === item?.work_order_id && Number(g.routing_step_seq) === Number(item?.routing_step_seq ?? item?.operation_seq ?? 10),
    )?.gate;
    const gate = gateInfo(ex?.gate || fallbackGate);
    const elapsedSec = computeElapsedSeconds(ex);
    const targetMin = toNum(ex?.setup_target_minutes ?? item?.setup_target_minutes, 0) + toNum(ex?.run_target_minutes ?? item?.run_target_minutes, 0);
    const actualLabor = ex?.actual_labor_minutes != null ? fmtNum(ex.actual_labor_minutes, 2) : (elapsedSec / 60).toFixed(2);
    const eff = ex?.labor_efficiency_pct != null ? fmtPct(ex.labor_efficiency_pct, 1) : "—";

    return `
      <div class="stack" style="gap: 12px;">
        ${gate.blocked ? `
          <div class="ncr-lock-banner" role="alert">
            <div>
              <div class="ncr-lock-title">NCR LOCK ACTIVE — OPERATION GATE BLOCKED</div>
              <div>
                Work order <strong class="mono">${esc(item?.work_order_id || "")}</strong> step
                <strong class="mono">${esc(item?.routing_step_seq ?? 10)}</strong> is locked by
                <strong class="mono">${esc(gate.ncrId || gate.label)}</strong>. QA MRB disposition is required before completing or advancing downstream.
              </div>
            </div>
            ${badge("BLOCKED BY NCR", "danger")}
          </div>
        ` : ""}

        <div class="kiosk-timer-bar">
          <div>
            <div class="control-label">Live Labor &amp; Machine Execution Timer</div>
            <div class="kiosk-clock" id="mes-live-clock">${esc(fmtClockSeconds(elapsedSec))}</div>
            <div class="mono muted" style="font-size: 11.5px; margin-top: 3px;">
              ${esc(st?.station_id || "—")} · ${esc(item?.work_order_id || "No WO")} · Step ${esc(item?.routing_step_seq ?? item?.operation_seq ?? "—")}
              ${ex?.operator_id ? ` · Operator: ${esc(ex.operator_id)}` : ""}
            </div>
          </div>

          <div class="row" style="gap: 10px;">
            <div class="kpi-card" style="padding: 8px 12px; min-width: 118px;">
              <div class="kpi-label">Target</div>
              <div class="kpi-value" style="font-size: 16px;">${esc(fmtNum(targetMin, 1))}m</div>
            </div>
            <div class="kpi-card" style="padding: 8px 12px; min-width: 118px;">
              <div class="kpi-label">Actual Labor</div>
              <div class="kpi-value" style="font-size: 16px;">${esc(actualLabor)}m</div>
            </div>
            <div class="kpi-card tone-${toNum(ex?.labor_efficiency_pct, 100) >= 95 ? "pass" : "warn"}" style="padding: 8px 12px; min-width: 118px;">
              <div class="kpi-label">Efficiency</div>
              <div class="kpi-value" style="font-size: 16px;">${esc(eff)}</div>
            </div>
            <div class="stack" style="gap: 4px; align-items: flex-end;">
              ${badge(fmtEnum(status), statusTone(status))}
              ${badge(gate.label, gate.blocked ? "danger" : gate.unlocked ? "pass" : "neutral")}
            </div>
          </div>
        </div>

        <div class="form-grid" style="align-items: end;">
          <div class="field">
            <label for="mes-op-serial">Parent Unit Serial No</label>
            <input type="text" id="mes-op-serial" class="kiosk-input mono" value="${esc(opForm.parent_serial)}" placeholder="SN-WO-001">
          </div>
          <div class="field">
            <label for="mes-op-good">Good Qty (on Complete)</label>
            <input type="number" id="mes-op-good" class="kiosk-input mono" min="0" step="1" value="${esc(opForm.good_qty)}">
          </div>
          <div class="field">
            <label for="mes-op-scrap">Scrap Qty</label>
            <input type="number" id="mes-op-scrap" class="kiosk-input mono" min="0" step="1" value="${esc(opForm.scrap_qty)}">
          </div>
          <div class="field">
            <label for="mes-op-reason">Pause Reason</label>
            <input type="text" id="mes-op-reason" class="kiosk-input" value="${esc(opForm.pause_reason)}">
          </div>
        </div>

        <div class="kiosk-timer-actions">
          <button type="button" class="btn kiosk-btn-lg btn-primary" data-mes-op="start" ${opBusy || !item ? "disabled" : ""}>
            ▶ Start
          </button>
          <button type="button" class="btn kiosk-btn-lg kiosk-btn-warn" data-mes-op="pause" ${opBusy || !item ? "disabled" : ""}>
            ❚❚ Pause
          </button>
          <button type="button" class="btn kiosk-btn-lg btn-subtle" data-mes-op="resume" ${opBusy || !item ? "disabled" : ""}>
            ↻ Resume
          </button>
          <button type="button" class="btn kiosk-btn-lg kiosk-btn-pass" data-mes-op="complete" ${opBusy || !item ? "disabled" : ""}>
            ✓ Complete
          </button>
        </div>

        ${opResultBanner}
      </div>
    `;
  }

  function renderClearanceOverlaysHtml() {
    const item = activeQueueItem();
    const rec = activeOverlayRecord(item);
    const overlay = rec?.overlay || rec;
    const items = Array.isArray(overlay?.items) ? overlay.items : (Array.isArray(item?.fit_overlay_targets) ? item.fit_overlay_targets : []);
    const overall = String(overlay?.overall_status || (items.some((i) => normalizeLight(i) === "red") ? "red" : items.some((i) => normalizeLight(i) === "amber") ? "amber" : "green")).toLowerCase();

    return `
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Live <code>bomcad-fit</code> 3D Clearance Overlays</h2>
            <div class="card-subtitle">Tap any card to isolate &amp; inspect the mating pair in the 3D viewer</div>
          </div>
          ${badge(`OVERALL ${overall.toUpperCase()}`, overall === "red" ? "danger" : overall === "amber" ? "warn" : "pass")}
        </div>
        <div class="card-body stack" style="gap: 10px;">
          ${items.length ? items.map((c, idx) => {
            const light = normalizeLight(c);
            const moving = Array.isArray(c.moving_solids) ? c.moving_solids : [];
            const mating = Array.isArray(c.mating_solids) ? c.mating_solids : [];
            const measured = c.least_clearance_mm ?? c.gap_mm;
            const targetMin = c.target_min_mm ?? (Array.isArray(c.target_gap_mm) ? c.target_gap_mm[0] : null);
            const targetMax = c.target_max_mm ?? (Array.isArray(c.target_gap_mm) ? c.target_gap_mm[1] : null);
            const interference = toNum(c.interference_mm3, 0);
            const tone = light === "red" ? "danger" : light === "amber" ? "warn" : "pass";

            return `
              <div class="clearance-card light-${light}" data-mes-fit-idx="${idx}" role="button" tabindex="0" title="Isolate solids in 3D viewer">
                <div class="row-between">
                  <div>
                    <strong>${esc(c.label || c.name || c.fit_id || `Fit ${idx + 1}`)}</strong>
                    <span class="mono muted" style="font-size: 11px; margin-left: 6px;">${esc(c.fit_id || "")}</span>
                  </div>
                  <div class="row" style="gap: 5px;">
                    ${badge(light.toUpperCase(), tone)}
                    ${c.fit_state ? badge(fmtEnum(c.fit_state), tone) : ""}
                  </div>
                </div>
                <div class="mono muted" style="font-size: 11.5px;">
                  ${esc(moving.join("+") || "—")} ↔ ${esc(mating.join("+") || "—")}
                </div>
                <div class="row-between mono" style="font-size: 12px;">
                  <span>Measured: <strong class="text-${tone}">${measured != null ? esc(fmtMm(measured)) : "Spec Ready"}</strong></span>
                  <span class="muted">
                    Target: ${targetMin != null ? esc(fmtMm(targetMin)) : "—"}${targetMax != null ? ` .. ${esc(fmtMm(targetMax))}` : "+"}
                  </span>
                </div>
                ${interference > 0 ? `<div class="mono text-danger" style="font-size: 11.5px;">Interference: <strong>${esc(fmtMm3(interference))}</strong></div>` : ""}
                ${c.summary ? `<div style="font-size: 11.5px; color: var(--fg-2);">${esc(c.summary)}</div>` : ""}
              </div>
            `;
          }).join("") : emptyState("No 3D clearance overlay items for this step", "Select a station with linked bomcad-fit step targets.")}
        </div>
      </div>
    `;
  }

  function renderQaBannerHtml() {
    if (qaError) {
      return errorBanner(qaError, { context: "In-Process QA Measurement Request Failed" });
    }
    if (!qaOutcome) return "";

    const o = qaOutcome;
    const gate = gateInfo(o.gate);
    const verdictStr = String(o.verdict || o.status || "").toLowerCase();
    const ncr = o.ncr || null;
    const ncrId = ncr?.id || o.ncr_id || gate.ncrId || "";
    const isLocked =
      gate.blocked ||
      Boolean(ncrId) ||
      Boolean(o.quarantine_intent) ||
      o.locked === true ||
      o.passed === false ||
      /(fail|reject|block|out_of_tolerance|ncr)/.test(verdictStr);

    if (isLocked) {
      const qi = o.quarantine_intent || null;
      return `
        <div class="ncr-lock-banner" role="alert">
          <div style="flex: 1; min-width: 240px;">
            <div class="ncr-lock-title">RED NCR LOCK — OUT-OF-TOLERANCE MEASUREMENT DETECTED</div>
            <div style="margin-top: 4px;">
              <strong>${esc(o.characteristic || qaForm.characteristic)}</strong> measured
              <strong class="mono">${esc(o.measured_value ?? qaForm.measured_value)} ${esc(o.unit || qaForm.unit)}</strong>
              ${o.spec_summary ? ` (${esc(o.spec_summary)})` : ""} — operation gate automatically locked!
            </div>
            <div class="row" style="margin-top: 8px; gap: 6px;">
              ${ncrId ? badge(`NCR: ${ncrId}`, "danger") : badge("NCR OPENED", "danger")}
              ${qi ? badge(`SAP ${qi.sap_movement_code || "322"} Quarantine Intent`, "warn") : ""}
              ${qi?.storage_location ? badge(`SLoc ${qi.storage_location}`, "neutral") : ""}
              ${badge(gate.label || "Blocked By NCR", "danger")}
            </div>
            ${(ncr?.description || qi?.reason || o.message) ? `<div class="muted" style="margin-top: 6px; font-size: 12px;">${esc(ncr?.description || qi?.reason || o.message)}</div>` : ""}
          </div>
          <div class="mono text-danger" style="font-weight: 800; font-size: 13px;">DOWNSTREAM LOCKED</div>
        </div>
      `;
    }

    return `
      <div class="verdict-banner verdict-pass" role="status">
        <div>
          <div class="verdict-headline">IN-PROCESS QA PASSED — DOWNSTREAM STEP UNLOCKED</div>
          <div style="margin-top: 3px;">
            <strong>${esc(o.characteristic || qaForm.characteristic)}</strong> =
            <strong class="mono">${esc(o.measured_value ?? qaForm.measured_value)} ${esc(o.unit || qaForm.unit)}</strong>
            within engineering tolerance.
            ${o.unlocked_next_step_seq ? ` Next step <strong class="mono">Op ${esc(o.unlocked_next_step_seq)}</strong> unlocked.` : ""}
          </div>
        </div>
        ${badge("QA PASS", "pass")}
      </div>
    `;
  }

  function renderGenealogyTableHtml() {
    const item = activeQueueItem();
    const allLinks = mesData?.genealogyLinks || [];
    const filtered = item
      ? allLinks.filter((l) => !l.work_order_id || l.work_order_id === item.work_order_id)
      : allLinks;
    const links = filtered.length ? filtered : allLinks;

    if (!links.length) {
      return emptyState("No child serial / lot genealogy bindings recorded yet", "Scan a component barcode above to bind it to the parent unit's birth certificate.");
    }
    return `
      <div class="table-wrap">
        <table class="data-table">
          <thead>
            <tr>
              <th>Parent Serial</th>
              <th>Component Part</th>
              <th>Child Serial / Lot</th>
              <th class="num">Qty</th>
              <th>3D Solid</th>
              <th>Bound By / Time</th>
            </tr>
          </thead>
          <tbody>
            ${links.map((l) => `
              <tr class="clickable" data-mes-solid="${esc(l.solid_name || "")}" title="Tap to select solid in 3D viewer">
                <td class="mono"><strong>${esc(l.parent_serial)}</strong></td>
                <td class="mono">
                  <div><strong>${esc(l.component_part)}</strong></div>
                  ${l.component_description ? `<div class="muted" style="font-size: 11px;">${esc(l.component_description)}</div>` : ""}
                </td>
                <td class="mono">${badge(formatChildLotSerial(l.child_lot_or_serial), "accent")}</td>
                <td class="num mono">${esc(fmtQty(l.qty))}</td>
                <td class="mono text-accent">${esc(l.solid_name || "—")}</td>
                <td class="mono muted" style="font-size: 11px;">${esc(l.bound_by || "operator")} · ${esc(fmtDate(l.bound_at))}</td>
              </tr>
            `).join("")}
          </tbody>
        </table>
      </div>
    `;
  }

  function syncDynamicPanels() {
    const item = activeQueueItem();
    const st = activeStation();
    const rec = activeOverlayRecord(item);

    const kpiHost = stage.querySelector("#mes-kpi-host");
    if (kpiHost) {
      const runningCount = (mesData?.executions || []).filter((e) => String(e.status).toLowerCase() === "running").length;
      const lockedCount = (mesData?.executions || []).filter((e) => gateInfo(e.gate).blocked || String(e.status).toLowerCase() === "blocked_by_ncr").length;
      kpiHost.innerHTML = `
        <div class="kpi-grid">
          ${kpiCard({ label: "Active Stations", value: String(mesData?.stations?.length || 0), meta: `${st?.station_id || "—"} selected`, tone: "accent" })}
          ${kpiCard({ label: "Dispatched Ops", value: String(mesData?.dispatchItems?.length || 0), meta: `${stationQueue(selectedStationId).length} at ${selectedStationId || "station"}`, tone: "info" })}
          ${kpiCard({ label: "Genealogy Links", value: String(mesData?.genealogyLinks?.length || 0), meta: `${mesData?.frozenAsBuilt?.length || 0} frozen as-built handoffs`, tone: "pass" })}
          ${kpiCard({ label: "Running / NCR Locks", value: `${runningCount} / ${lockedCount}`, meta: `${mesData?.eventCount || 0} MES events logged`, tone: lockedCount > 0 ? "danger" : "pass" })}
        </div>
      `;
    }

    const stHost = stage.querySelector("#mes-stations-host");
    if (stHost) stHost.innerHTML = renderStationSelectorHtml();

    const qHost = stage.querySelector("#mes-queue-host");
    if (qHost) qHost.innerHTML = renderQueueHtml();

    const timerHost = stage.querySelector("#mes-timer-host");
    if (timerHost) timerHost.innerHTML = renderTimerHtml();

    const overlayHost = stage.querySelector("#mes-overlay-host");
    if (overlayHost) overlayHost.innerHTML = renderClearanceOverlaysHtml();

    const qaBannerHost = stage.querySelector("#mes-qa-banner-host");
    if (qaBannerHost) qaBannerHost.innerHTML = renderQaBannerHtml();

    const genBannerHost = stage.querySelector("#mes-gen-banner-host");
    if (genBannerHost) genBannerHost.innerHTML = genResultBanner;

    const genTableHost = stage.querySelector("#mes-genealogy-table-host");
    if (genTableHost) genTableHost.innerHTML = renderGenealogyTableHtml();

    // Sync form input values for WO / serial / solid
    const genWo = stage.querySelector("#mes-gen-wo");
    const genSer = stage.querySelector("#mes-gen-parent");
    const genPart = stage.querySelector("#mes-gen-part");
    const genSolid = stage.querySelector("#mes-gen-solid");
    const qaWo = stage.querySelector("#mes-qa-wo");
    const qaSer = stage.querySelector("#mes-qa-parent");
    if (genWo && item?.work_order_id) genWo.value = item.work_order_id;
    if (genSer) genSer.value = genForm.parent_serial;
    if (genPart && !genPart.value && genForm.component_part) genPart.value = genForm.component_part;
    if (genSolid) genSolid.value = genForm.solid_name;
    if (qaWo && item?.work_order_id) qaWo.value = item.work_order_id;
    if (qaSer) qaSer.value = qaForm.parent_serial;

    // Update <bomcad-viewer> mesh URL when station/WO changes
    const meshRaw = item?.mesh_url || item?.scene_mesh_filename || item?.scene_mesh_path || rec?.scene_mesh_filename || st?.mesh_url || "";
    const meshUrl = resolveMeshUrl(meshRaw);
    const viewer = stage.querySelector("#mes-viewer");
    const facts = stage.querySelector("#mes-viewer-facts");
    if (viewer && meshUrl && meshUrl !== lastMeshUrl) {
      lastMeshUrl = meshUrl;
      if (facts) {
        facts.classList.remove("text-danger");
        facts.textContent = `Loading ${meshUrl}…`;
      }
      viewer.clear?.();
      viewer.setAttribute("src", meshUrl);
    }

    wireDynamicEvents();
  }

  function wireDynamicEvents() {
    const viewer = stage.querySelector("#mes-viewer");

    stage.querySelectorAll("[data-mes-station]").forEach((btn) => {
      btn.addEventListener("click", () => {
        selectedStationId = btn.dataset.mesStation;
        selectedQueueKey = "";
        opResultBanner = "";
        genResultBanner = "";
        qaOutcome = null;
        qaError = null;
        syncSelectionDefaults();
        syncDynamicPanels();
      });
    });

    stage.querySelectorAll("[data-mes-queue]").forEach((row) => {
      row.addEventListener("click", () => {
        selectedQueueKey = row.dataset.mesQueue;
        opResultBanner = "";
        syncSelectionDefaults();
        syncDynamicPanels();
      });
    });

    stage.querySelectorAll("[data-mes-op]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        const action = btn.dataset.mesOp;
        const item = activeQueueItem();
        if (!item) return;
        opForm.parent_serial = stage.querySelector("#mes-op-serial")?.value?.trim() || opForm.parent_serial;
        opForm.good_qty = stage.querySelector("#mes-op-good")?.value || "1";
        opForm.scrap_qty = stage.querySelector("#mes-op-scrap")?.value || "0";
        opForm.pause_reason = stage.querySelector("#mes-op-reason")?.value?.trim() || "Operator pause";

        opBusy = true;
        opResultBanner = "";
        syncDynamicPanels();
        try {
          const payload = {
            station_id: selectedStationId,
            work_order_id: item.work_order_id,
            operation_seq: Number(item.routing_step_seq ?? item.operation_seq ?? 10),
            action,
            parent_serial: opForm.parent_serial || undefined,
            reason: action === "pause" ? opForm.pause_reason : undefined,
            good_qty: action === "complete" ? Number(opForm.good_qty || 1) : undefined,
            scrap_qty: action === "complete" ? Number(opForm.scrap_qty || 0) : undefined,
          };
          const res = await ctx.api.mesOperation(payload);
          if (isStale()) return;
          opBusy = false;
          const statusLabel = res?.execution?.status || res?.status || action;
          opResultBanner = banner({
            tone: "pass",
            title: `Operation ${fmtEnum(action)} Recorded`,
            message: `${item.work_order_id} Op ${payload.operation_seq} at ${selectedStationId} → ${fmtEnum(statusLabel)}.`,
          });
          ctx.toast(`MES ${action}: ${item.work_order_id} Op ${payload.operation_seq}`, "pass");
          await fetchMesData();
          if (!isStale()) syncDynamicPanels();
        } catch (err) {
          if (isStale()) return;
          opBusy = false;
          opResultBanner = errorBanner(err, { context: `MES Operation '${action}' Rejected` });
          syncDynamicPanels();
        }
      });
    });

    stage.querySelectorAll("[data-mes-fit-idx]").forEach((card) => {
      const isolate = () => {
        const item = activeQueueItem();
        const rec = activeOverlayRecord(item);
        const overlay = rec?.overlay || rec;
        const list = Array.isArray(overlay?.items) ? overlay.items : (item?.fit_overlay_targets || []);
        const fit = list[Number(card.dataset.mesFitIdx)];
        if (!fit || !viewer) return;
        const solids = [...(fit.moving_solids || []), ...(fit.mating_solids || [])].filter(Boolean);
        if (solids.length) {
          viewer.clear?.();
          viewer.only?.(solids);
          viewer.highlight?.(solids);
          viewer.frame?.(solids);
          ctx.toast(`Isolated ${solids.join(" ↔ ")} in 3D assembly`);
        }
      };
      card.addEventListener("click", isolate);
      card.addEventListener("keydown", (ev) => {
        if (ev.key === "Enter" || ev.key === " ") {
          ev.preventDefault();
          isolate();
        }
      });
    });

    stage.querySelectorAll("[data-mes-solid]").forEach((row) => {
      row.addEventListener("click", () => {
        const solid = row.dataset.mesSolid;
        if (solid && viewer) {
          viewer.clear?.();
          viewer.select?.(solid);
          viewer.frame?.([solid]);
        }
      });
    });
  }

  // Mount shell once so WebGL <bomcad-viewer> stays intact during live updates & timer ticks.
  const travelerUrl = ctx.api.docPdfUrl("traveler");

  stage.innerHTML = `
    <div class="view-header">
      <div>
        <h1 class="view-title">3D Shop-Floor MES Kiosk</h1>
        <p class="view-subtitle">
          Glove/tablet touch terminal · Live 3D assembly + <code>bomcad-fit</code> clearance overlays, labor timers, barcode genealogy, and QA NCR gates
        </p>
      </div>
      <div class="view-actions">
        <button type="button" class="btn kiosk-btn btn-subtle" id="mes-preview-traveler">
          Preview Traveler PDF
        </button>
        <a class="btn kiosk-btn btn-primary" id="mes-print-traveler" href="${esc(travelerUrl)}" target="_blank" rel="noopener">
          Print QR Shop-Floor Traveler (PDF)
        </a>
      </div>
    </div>

    <div id="mes-kpi-host"></div>

    <!-- Station Selector -->
    <div class="card">
      <div class="card-header">
        <div>
          <h2 class="card-title">Shop-Floor Kiosk Stations</h2>
          <div class="card-subtitle">Tap a physical work station to switch active dispatch queue &amp; 3D assembly instructions</div>
        </div>
        ${badge("Touch Kiosk Mode ≥44px", "accent")}
      </div>
      <div class="card-body" id="mes-stations-host"></div>
    </div>

    <!-- Live Operation Timer & Execution Controls -->
    <div class="card" style="border-color: var(--accent-border);">
      <div class="card-body" id="mes-timer-host"></div>
    </div>

    <!-- Live 3D Assembly beside Live bomcad-fit Green/Amber/Red Clearance Overlays -->
    <div class="kiosk-3d-layout">
      <div class="stack">
        ${viewerHostHtml({
          id: "mes-viewer",
          src: "",
          mode: "select",
          height: 440,
          theme: ctx.theme,
          subtitle: "Tap a solid in 3D to auto-fill Genealogy solid_name · Orbit/zoom with touch or mouse",
        })}
        <div class="row">
          <button type="button" class="btn kiosk-btn btn-subtle" id="mes-highlight-step">Highlight Step Solids</button>
          <button type="button" class="btn kiosk-btn btn-subtle" id="mes-reset-3d">Reset 3D Camera</button>
        </div>
      </div>
      <div id="mes-overlay-host"></div>
    </div>

    <!-- Active Work Order Queue -->
    <div class="card">
      <div class="card-header">
        <div>
          <h2 class="card-title">Station Dispatch Queue</h2>
          <div class="card-subtitle">Priority-sorted routing operations linked to 3D scenes &amp; fit specifications</div>
        </div>
      </div>
      <div class="card-body-flush" id="mes-queue-host"></div>
    </div>

    <!-- Barcode Serial/Lot Genealogy + In-Process QA Measurement Entry -->
    <div class="grid-2">
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Barcode Serial / Lot Genealogy Scan</h2>
            <div class="card-subtitle">Live <code>POST /api/mes/genealogy</code> · Binds child component serial/lot to parent as-built tree</div>
          </div>
          ${badge("Birth Certificate", "info")}
        </div>
        <div class="card-body stack" style="gap: 12px;">
          <form id="mes-genealogy-form" class="stack" style="gap: 10px;">
            <div class="form-grid">
              <div class="field">
                <label for="mes-gen-wo">Work Order ID</label>
                <input type="text" id="mes-gen-wo" class="kiosk-input mono" required>
              </div>
              <div class="field">
                <label for="mes-gen-parent">Parent Unit Serial</label>
                <input type="text" id="mes-gen-parent" class="kiosk-input mono" placeholder="SN-VT-MCR-2026-001" required>
              </div>
            </div>
            <div class="form-grid">
              <div class="field">
                <label for="mes-gen-part">Component Part ID</label>
                <input type="text" id="mes-gen-part" class="kiosk-input mono" placeholder="VT-MOTOR-IEC100" required>
              </div>
              <div class="field">
                <label for="mes-gen-child">Scanned Child Serial / Lot Barcode</label>
                <input type="text" id="mes-gen-child" class="kiosk-input mono" placeholder="SN-MTR-2026-8841 or LOT-CU-09" required>
              </div>
            </div>
            <div class="form-grid">
              <div class="field">
                <label for="mes-gen-qty">Quantity</label>
                <input type="number" id="mes-gen-qty" class="kiosk-input mono" min="0.01" step="any" value="1" required>
              </div>
              <div class="field">
                <label for="mes-gen-solid">3D Solid Name (or tap in 3D)</label>
                <input type="text" id="mes-gen-solid" class="kiosk-input mono" placeholder="drive_motor" required>
              </div>
            </div>
            <button type="submit" class="btn kiosk-btn btn-primary" id="mes-gen-submit">
              Bind Scanned Component to Genealogy
            </button>
          </form>
          <div id="mes-gen-banner-host"></div>
        </div>
      </div>

      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">In-Process QA Measurement Entry</h2>
            <div class="card-subtitle">Live <code>POST /api/mes/qa</code> · Out-of-tolerance reading triggers instant RED NCR Lock + SAP 322 Quarantine</div>
          </div>
          ${badge("Auto-NCR Gate", "warn")}
        </div>
        <div class="card-body stack" style="gap: 12px;">
          <form id="mes-qa-form" class="stack" style="gap: 10px;">
            <div class="form-grid">
              <div class="field">
                <label for="mes-qa-wo">Work Order ID</label>
                <input type="text" id="mes-qa-wo" class="kiosk-input mono" required>
              </div>
              <div class="field">
                <label for="mes-qa-parent">Parent Unit Serial</label>
                <input type="text" id="mes-qa-parent" class="kiosk-input mono" placeholder="SN-VT-MCR-2026-001" required>
              </div>
            </div>
            <div class="form-grid">
              <div class="field">
                <label for="mes-qa-char">QA Characteristic</label>
                <input type="text" id="mes-qa-char" class="kiosk-input mono" list="mes-qa-char-list" value="${esc(qaForm.characteristic)}" required>
                <datalist id="mes-qa-char-list">
                  <option value="housing_bore_diameter_mm"></option>
                  <option value="mounting_bolt_torque_nm"></option>
                  <option value="hipot_dielectric_withstand_v"></option>
                  <option value="shaft_runout_mm"></option>
                </datalist>
              </div>
              <div class="field">
                <label for="mes-qa-val">Measured Value</label>
                <input type="number" id="mes-qa-val" class="kiosk-input mono" step="any" placeholder="e.g. 50.02 or 52.80 (OOT)" required>
              </div>
              <div class="field">
                <label for="mes-qa-unit">Unit</label>
                <select id="mes-qa-unit" class="kiosk-select mono">
                  <option value="mm">mm</option>
                  <option value="V">V</option>
                  <option value="N·m">N·m</option>
                  <option value="Ea">Ea</option>
                </select>
              </div>
            </div>
            <button type="submit" class="btn kiosk-btn btn-primary" id="mes-qa-submit">
              Record In-Process QA Measurement
            </button>
          </form>
          <div id="mes-qa-banner-host"></div>
        </div>
      </div>
    </div>

    <!-- Bound Genealogy Table -->
    <div class="card">
      <div class="card-header">
        <div>
          <h2 class="card-title">Recorded Parent-Child Genealogy Links</h2>
          <div class="card-subtitle">As-built component traceability bound on the shop floor · Tap a row to highlight the solid in 3D</div>
        </div>
      </div>
      <div class="card-body-flush" id="mes-genealogy-table-host"></div>
    </div>
  `;

  const viewer = stage.querySelector("#mes-viewer");
  const facts = stage.querySelector("#mes-viewer-facts");
  bindViewerTelemetry(viewer, facts, {
    onSelect(detail) {
      const solid = detail?.solid || detail?.name || (Array.isArray(detail?.solids) ? detail.solids[0] : "");
      if (solid) {
        genForm.solid_name = String(solid);
        const inp = stage.querySelector("#mes-gen-solid");
        if (inp) inp.value = genForm.solid_name;
        ctx.toast(`Selected 3D solid: ${solid}`);
      }
    },
  });

  stage.querySelector("#mes-preview-traveler")?.addEventListener("click", () => {
    ctx.openDrawer({
      title: "QR Shop-Floor Production Traveler (PDF)",
      subtitle: `GET ${travelerUrl}`,
      rawText: travelerUrl,
      html: `
        <div class="stack" style="gap: 10px;">
          <div class="row-between">
            <span class="muted">Live streamed <code>application/pdf</code> from <code>crates/docs-pdf</code></span>
            <a class="btn btn-primary btn-sm" href="${esc(travelerUrl)}" download="shop-floor-traveler.pdf" target="_blank" rel="noopener">Download PDF</a>
          </div>
          <iframe class="pdf-frame" src="${esc(travelerUrl)}" title="QR Shop-Floor Production Traveler PDF"></iframe>
        </div>
      `,
    });
  });

  stage.querySelector("#mes-highlight-step")?.addEventListener("click", () => {
    const item = activeQueueItem();
    const solids = item?.highlight_solids || [];
    if (viewer && solids.length) {
      viewer.clear?.();
      viewer.highlight?.(solids);
      viewer.frame?.(solids);
      ctx.toast(`Highlighted step solids: ${solids.join(", ")}`);
    } else {
      ctx.toast("No specific highlight solids configured for this step");
    }
  });

  stage.querySelector("#mes-reset-3d")?.addEventListener("click", () => {
    viewer?.clear?.();
    viewer?.frame?.();
  });

  stage.querySelector("#mes-genealogy-form")?.addEventListener("submit", async (ev) => {
    ev.preventDefault();
    if (genBusy) return;
    const item = activeQueueItem();
    const payload = {
      work_order_id: stage.querySelector("#mes-gen-wo")?.value?.trim() || item?.work_order_id || "",
      parent_serial: stage.querySelector("#mes-gen-parent")?.value?.trim() || "",
      component_part: stage.querySelector("#mes-gen-part")?.value?.trim() || "",
      child_lot_or_serial: stage.querySelector("#mes-gen-child")?.value?.trim() || "",
      qty: Number(stage.querySelector("#mes-gen-qty")?.value || 1),
      solid_name: stage.querySelector("#mes-gen-solid")?.value?.trim() || "",
      station_id: selectedStationId,
      routing_step_seq: Number(item?.routing_step_seq ?? item?.operation_seq ?? 10),
    };
    genForm = { ...genForm, ...payload };
    genBusy = true;
    genResultBanner = "";
    const submitBtn = stage.querySelector("#mes-gen-submit");
    if (submitBtn) {
      submitBtn.disabled = true;
      submitBtn.textContent = "Binding Genealogy…";
    }
    try {
      await ctx.api.mesGenealogy(payload);
      if (isStale()) return;
      genResultBanner = banner({
        tone: "pass",
        title: "Component Genealogy Bound",
        message: `Bound ${payload.component_part} (${payload.child_lot_or_serial}) to parent ${payload.parent_serial} on solid '${payload.solid_name}'.`,
      });
      ctx.toast(`Genealogy bound: ${payload.child_lot_or_serial}`, "pass");
      await fetchMesData();
    } catch (err) {
      if (isStale()) return;
      genResultBanner = errorBanner(err, { context: "Genealogy Scan Rejected" });
    } finally {
      if (!isStale()) {
        genBusy = false;
        if (submitBtn) {
          submitBtn.disabled = false;
          submitBtn.textContent = "Bind Scanned Component to Genealogy";
        }
        syncDynamicPanels();
      }
    }
  });

  stage.querySelector("#mes-qa-form")?.addEventListener("submit", async (ev) => {
    ev.preventDefault();
    if (qaBusy) return;
    const item = activeQueueItem();
    const payload = {
      work_order_id: stage.querySelector("#mes-qa-wo")?.value?.trim() || item?.work_order_id || "",
      parent_serial: stage.querySelector("#mes-qa-parent")?.value?.trim() || "",
      station_id: selectedStationId,
      operation_seq: Number(item?.routing_step_seq ?? item?.operation_seq ?? 10),
      characteristic: stage.querySelector("#mes-qa-char")?.value?.trim() || "",
      measured_value: Number(stage.querySelector("#mes-qa-val")?.value),
      unit: stage.querySelector("#mes-qa-unit")?.value || "mm",
    };
    qaForm = { ...qaForm, ...payload };
    qaBusy = true;
    qaError = null;
    qaOutcome = null;
    const submitBtn = stage.querySelector("#mes-qa-submit");
    if (submitBtn) {
      submitBtn.disabled = true;
      submitBtn.textContent = "Evaluating Tolerance & Gate…";
    }
    try {
      const res = await ctx.api.mesQa(payload);
      if (isStale()) return;
      qaOutcome = res;
      const locked = gateInfo(res?.gate).blocked || Boolean(res?.ncr || res?.ncr_id) || res?.passed === false;
      ctx.toast(locked ? "OUT OF TOLERANCE — NCR LOCK ACTIVATED!" : "In-Process QA Passed", locked ? "danger" : "pass");
      await fetchMesData();
    } catch (err) {
      if (isStale()) return;
      qaError = err;
    } finally {
      if (!isStale()) {
        qaBusy = false;
        if (submitBtn) {
          submitBtn.disabled = false;
          submitBtn.textContent = "Record In-Process QA Measurement";
        }
        syncDynamicPanels();
      }
    }
  });

  syncDynamicPanels();

  // Live 1-second clock refresh while an operation is running (cleaned up on route change).
  const timerId = setInterval(() => {
    if (isStale()) return;
    const item = activeQueueItem();
    const ex = activeExecution(item);
    if (ex && String(ex.status).toLowerCase() === "running") {
      const clockEl = stage.querySelector("#mes-live-clock");
      if (clockEl) clockEl.textContent = fmtClockSeconds(computeElapsedSeconds(ex));
    }
  }, 1000);

  return () => clearInterval(timerId);
}
