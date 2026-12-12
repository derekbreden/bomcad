// View 11: WMS Barcode & Plant Maintenance (PM)
// Live endpoints:
//   GET  /api/wms/overview
//   POST /api/wms/putaway
//   POST /api/wms/scan
//   GET  /api/maintenance/overview
//   POST /api/maintenance/meter
//   POST /api/maintenance/breakdown

import {
  esc,
  fmtDate,
  fmtEnum,
  fmtMoney,
  fmtNum,
  fmtQty,
  stockBucketLabel,
  toNum,
} from "../lib/format.js";
import {
  badge,
  banner,
  emptyState,
  errorBanner,
  kpiCard,
  progressBar,
  statusTone,
} from "../lib/ui.js";

const ZONE_ORDER = [
  "receiving",
  "forward_pick",
  "bulk_storage",
  "cold_or_dry_box",
  "project_q_zone",
  "quarantine_zone",
  "packing_stage",
  "shipping_dock",
];

function normalizeWms(raw) {
  const src = raw?.wms || raw || {};
  return {
    bins: Array.isArray(src.bins) ? src.bins : [],
    slots: Array.isArray(src.slots || src.stock_slots) ? (src.slots || src.stock_slots) : [],
    occupancies: Array.isArray(src.occupancies || src.occupancy) ? (src.occupancies || src.occupancy) : [],
    putawaySuggestions: Array.isArray(src.putaway_suggestions) ? src.putaway_suggestions : [],
    waves: Array.isArray(src.waves || src.pick_waves) ? (src.waves || src.pick_waves) : [],
    handlingUnits: Array.isArray(src.handling_units) ? src.handling_units : [],
    manifests: Array.isArray(src.manifests) ? src.manifests : [],
    conservationVerified: src.conservation_verified !== false,
    eventCount: src.wms_event_count ?? src.event_count ?? 0,
  };
}

function normalizePm(raw) {
  const src = raw?.maintenance || raw || {};
  return {
    equipment: Array.isArray(src.equipment) ? src.equipment : [],
    meterReadings: Array.isArray(src.meter_readings) ? src.meter_readings : [],
    pmPlans: Array.isArray(src.pm_plans) ? src.pm_plans : [],
    orders: Array.isArray(src.orders || src.maintenance_orders || src.due_pm_orders)
      ? (src.orders || src.maintenance_orders || src.due_pm_orders)
      : [],
    dueEvaluations: Array.isArray(src.due_evaluations || src.due_pm_evaluations)
      ? (src.due_evaluations || src.due_pm_evaluations)
      : [],
    activeBreakdowns: Array.isArray(src.active_breakdowns) ? src.active_breakdowns : [],
    eventCount: src.pm_event_count ?? src.event_count ?? 0,
  };
}

function heatClass(pct, activeSlots) {
  if (!activeSlots && pct <= 0) return "heat-empty";
  if (pct > 95) return "heat-full";
  if (pct >= 75) return "heat-high";
  if (pct >= 45) return "heat-med";
  return "heat-low";
}

function formatTrigger(trigger) {
  if (!trigger) return "—";
  if (typeof trigger === "string") return fmtEnum(trigger);
  if (typeof trigger === "object") {
    if ("calendar_interval_days" in trigger) return `Every ${trigger.calendar_interval_days} days`;
    if ("runtime_hours_interval" in trigger) return `Every ${trigger.runtime_hours_interval} hrs`;
    if ("cycle_count_interval" in trigger) return `Every ${Number(trigger.cycle_count_interval).toLocaleString("en-US")} cycles`;
    if ("combined_first_due" in trigger) {
      const c = trigger.combined_first_due || {};
      const parts = [];
      if (c.calendar_interval_days) parts.push(`${c.calendar_interval_days}d`);
      if (c.runtime_hours_interval) parts.push(`${c.runtime_hours_interval}h`);
      if (c.cycle_count_interval) parts.push(`${Number(c.cycle_count_interval).toLocaleString("en-US")} cyc`);
      return `First Due (${parts.join(" / ")})`;
    }
  }
  return fmtEnum(trigger);
}

function planHourInterval(plan) {
  const t = plan?.trigger;
  if (!t || typeof t !== "object") return null;
  if ("runtime_hours_interval" in t) return toNum(t.runtime_hours_interval, null);
  if ("combined_first_due" in t && t.combined_first_due?.runtime_hours_interval) {
    return toNum(t.combined_first_due.runtime_hours_interval, null);
  }
  return null;
}

function planCycleInterval(plan) {
  const t = plan?.trigger;
  if (!t || typeof t !== "object") return null;
  if ("cycle_count_interval" in t) return toNum(t.cycle_count_interval, null);
  if ("combined_first_due" in t && t.combined_first_due?.cycle_count_interval) {
    return toNum(t.combined_first_due.cycle_count_interval, null);
  }
  return null;
}

function formatSscc(sscc) {
  const raw = String(sscc || "").trim();
  if (!raw) return "—";
  return raw.startsWith("(00)") ? raw : `(00)${raw}`;
}

export async function renderWmsPm(stage, ctx, isStale) {
  let activeTab = "wms"; // "wms" | "pm"
  let wmsData = null;
  let pmData = null;
  let wmsError = null;
  let pmError = null;

  let selectedBinId = "";
  let putawayBusy = false;
  let putawayResult = null;
  let putawayError = null;

  let scanCommand = "ConfirmPutaway";
  let scanBusy = false;
  let scanBanner = "";

  let meterBusy = false;
  let meterBanner = "";
  let breakdownBusy = false;
  let breakdownResult = null;
  let breakdownError = null;

  let putawayForm = {
    part_id: "",
    lot_id: "LOT-2026-041",
    qty: "12",
    weight_kg: "48",
    bucket: "unrestricted",
    wbs_id: "WBS-CRANE-01",
    abc_class: "A",
    is_hazmat: false,
  };

  let scanForm = {
    bin_barcode: "",
    part_id: "",
    lot_id: "",
    qty: "1",
    weight_kg: "10",
    wave_id: "",
    task_id: "",
    counted_qty: "10",
    lpn: "",
    carrier: "UPS Freight",
    tracking_no: "1Z999AA10123456784",
  };

  let meterForm = {
    equipment_id: "",
    delta_hours: "40",
    delta_cycles: "250",
  };

  let breakdownForm = {
    equipment_id: "",
    duration_hours: "48",
    reason: "Spindle bearing seizure — unplanned CNC breakdown",
  };

  async function loadAll() {
    const [wRes, pRes] = await Promise.allSettled([
      ctx.api.wmsOverview(),
      ctx.api.maintenanceOverview(),
    ]);
    if (isStale()) return;

    if (wRes.status === "fulfilled") {
      wmsData = normalizeWms(wRes.value);
      wmsError = null;
      if (!selectedBinId && wmsData.bins.length) {
        selectedBinId = wmsData.bins[0].bin_id;
      }
      if (!putawayForm.part_id) {
        putawayForm.part_id =
          wmsData.slots[0]?.key?.part_id ||
          wmsData.bins.find((b) => b.dedicated_part)?.dedicated_part ||
          "VT-MOTOR-IEC100";
      }
      if (!scanForm.bin_barcode && wmsData.bins.length) {
        scanForm.bin_barcode = wmsData.bins[0].barcode || `BOMCAD:BIN:${wmsData.bins[0].plant}:${wmsData.bins[0].bin_id}`;
      }
      if (!scanForm.part_id) {
        scanForm.part_id = putawayForm.part_id;
      }
      if (!scanForm.wave_id && wmsData.waves.length) {
        scanForm.wave_id = wmsData.waves[0].wave_id || "";
        const firstTask = (wmsData.waves[0].tasks || [])[0];
        if (firstTask) {
          scanForm.task_id = firstTask.task_id || "";
        }
      }
      if (!scanForm.lpn && wmsData.handlingUnits.length) {
        scanForm.lpn = wmsData.handlingUnits[0].lpn || "";
      }
    } else {
      wmsError = wRes.reason;
    }

    if (pRes.status === "fulfilled") {
      pmData = normalizePm(pRes.value);
      pmError = null;
      if (!meterForm.equipment_id && pmData.equipment.length) {
        meterForm.equipment_id = pmData.equipment[0].equipment_id;
      }
      if (!breakdownForm.equipment_id && pmData.equipment.length) {
        const cnc = pmData.equipment.find(
          (e) => String(e.category).toLowerCase().includes("cnc") || String(e.equipment_id).toUpperCase().includes("CNC"),
        );
        breakdownForm.equipment_id = (cnc || pmData.equipment[0]).equipment_id;
      }
    } else {
      pmError = pRes.reason;
    }
  }

  function renderPutawayOutcome() {
    if (putawayError) {
      return errorBanner(putawayError, { context: "Directed Putaway Calculation Failed" });
    }
    if (!putawayResult) return "";

    const r = putawayResult.suggestion || putawayResult;
    const bin = r.recommended_bin || r.bin || null;
    const bd = r.breakdown || {};
    const candidates = Array.isArray(r.candidates) ? r.candidates : [];
    const rejected = Array.isArray(r.rejected) ? r.rejected : [];

    return `
      <div class="stack" style="margin-top: 12px; gap: 10px;">
        <div class="verdict-banner verdict-pass">
          <div>
            <div class="verdict-headline">
              DIRECTED BIN: <span class="mono">${esc(bin?.bin_id || r.bin_id || "—")}</span>
              ${bin?.zone ? ` (${esc(fmtEnum(bin.zone))})` : ""}
            </div>
            <div class="mono" style="margin-top: 3px; font-size: 12px;">
              Barcode: <strong>${esc(bin?.barcode || "—")}</strong>
              ${bin?.aisle ? ` · Aisle ${esc(bin.aisle)} / Rack ${esc(bin.rack)} / Lvl ${esc(bin.level)}` : ""}
              · Score: <strong>${esc(r.score ?? bd.total ?? "—")}</strong>
            </div>
          </div>
          <div class="row">
            ${bin?.abc_class ? badge(`ABC ${bin.abc_class}`, "accent") : ""}
            <button type="button" class="btn btn-subtle btn-sm" id="wms-use-putaway-bin" data-barcode="${esc(bin?.barcode || "")}">
              Send to Barcode Scan
            </button>
          </div>
        </div>

        ${Object.keys(bd).length ? `
          <div class="evidence-box">
            <div class="evidence-kv"><span class="evidence-k">Dedicated Part</span><span class="evidence-v mono">${esc(bd.dedicated_part ?? 0)}</span></div>
            <div class="evidence-kv"><span class="evidence-k">Zone Affinity</span><span class="evidence-v mono">${esc(bd.zone_affinity ?? 0)}</span></div>
            <div class="evidence-kv"><span class="evidence-k">ABC Velocity</span><span class="evidence-v mono">${esc(bd.abc_affinity ?? 0)}</span></div>
            <div class="evidence-kv"><span class="evidence-k">Consolidation</span><span class="evidence-v mono">${esc(bd.consolidation ?? 0)}</span></div>
            <div class="evidence-kv"><span class="evidence-k">Hazmat</span><span class="evidence-v mono">${esc(bd.hazmat ?? 0)}</span></div>
            <div class="evidence-kv"><span class="evidence-k">Capacity Fit</span><span class="evidence-v mono">${esc(bd.capacity ?? 0)}</span></div>
          </div>
        ` : ""}

        ${candidates.length > 1 ? `
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>
                  <th>Rank</th>
                  <th>Bin</th>
                  <th>Zone</th>
                  <th class="num">Score</th>
                  <th class="num">Rem Weight</th>
                  <th class="num">Rem Vol</th>
                </tr>
              </thead>
              <tbody>
                ${candidates.slice(0, 5).map((c, idx) => `
                  <tr>
                    <td class="mono">#${idx + 1}</td>
                    <td class="mono"><strong>${esc(c.bin?.bin_id)}</strong></td>
                    <td>${badge(fmtEnum(c.bin?.zone), "neutral")}</td>
                    <td class="num mono"><strong>${esc(c.score)}</strong></td>
                    <td class="num mono">${esc(fmtNum(c.remaining_weight_kg, 1))} kg</td>
                    <td class="num mono">${esc(fmtNum(c.remaining_volume_m3, 3))} m³</td>
                  </tr>
                `).join("")}
              </tbody>
            </table>
          </div>
        ` : ""}

        ${rejected.length ? `
          <div class="muted" style="font-size: 11.5px;">
            Excluded ineligible bins (${rejected.length}):
            ${rejected.slice(0, 6).map((rj) => `<span class="mono">${esc(rj.bin_id)}</span> (${esc(fmtEnum(rj.reason?.reason || rj.reason))})`).join(" · ")}
          </div>
        ` : ""}
      </div>
    `;
  }

  function renderScanFields() {
    if (scanCommand === "ConfirmPutaway") {
      return `
        <div class="form-grid">
          <div class="field">
            <label for="scan-bin">Bin Barcode</label>
            <input type="text" id="scan-bin" class="kiosk-input mono" value="${esc(scanForm.bin_barcode)}" placeholder="BOMCAD:BIN:US-01:A01-R01-L1" required>
          </div>
          <div class="field">
            <label for="scan-part">Part ID</label>
            <input type="text" id="scan-part" class="kiosk-input mono" value="${esc(scanForm.part_id)}" required>
          </div>
          <div class="field">
            <label for="scan-lot">Lot ID (optional)</label>
            <input type="text" id="scan-lot" class="kiosk-input mono" value="${esc(scanForm.lot_id)}" placeholder="LOT-2026-01">
          </div>
          <div class="field">
            <label for="scan-qty">Qty</label>
            <input type="number" id="scan-qty" class="kiosk-input mono" min="0.01" step="any" value="${esc(scanForm.qty)}" required>
          </div>
          <div class="field">
            <label for="scan-weight">Weight (kg)</label>
            <input type="number" id="scan-weight" class="kiosk-input mono" min="0.01" step="any" value="${esc(scanForm.weight_kg)}" required>
          </div>
        </div>
      `;
    }
    if (scanCommand === "ConfirmPick") {
      return `
        <div class="form-grid">
          <div class="field">
            <label for="scan-wave">Wave ID</label>
            <input type="text" id="scan-wave" class="kiosk-input mono" value="${esc(scanForm.wave_id)}" placeholder="WAVE-2026-001" required>
          </div>
          <div class="field">
            <label for="scan-task">Pick Task ID</label>
            <input type="text" id="scan-task" class="kiosk-input mono" value="${esc(scanForm.task_id)}" placeholder="PICK-001" required>
          </div>
          <div class="field">
            <label for="scan-bin">Scanned Bin Barcode</label>
            <input type="text" id="scan-bin" class="kiosk-input mono" value="${esc(scanForm.bin_barcode)}" required>
          </div>
          <div class="field">
            <label for="scan-lot">Scanned Lot ID</label>
            <input type="text" id="scan-lot" class="kiosk-input mono" value="${esc(scanForm.lot_id)}">
          </div>
          <div class="field">
            <label for="scan-qty">Picked Qty</label>
            <input type="number" id="scan-qty" class="kiosk-input mono" min="0.01" step="any" value="${esc(scanForm.qty)}" required>
          </div>
        </div>
      `;
    }
    if (scanCommand === "CycleCountScan") {
      return `
        <div class="form-grid">
          <div class="field">
            <label for="scan-bin">Bin Barcode</label>
            <input type="text" id="scan-bin" class="kiosk-input mono" value="${esc(scanForm.bin_barcode)}" required>
          </div>
          <div class="field">
            <label for="scan-part">Part ID</label>
            <input type="text" id="scan-part" class="kiosk-input mono" value="${esc(scanForm.part_id)}" required>
          </div>
          <div class="field">
            <label for="scan-lot">Lot ID</label>
            <input type="text" id="scan-lot" class="kiosk-input mono" value="${esc(scanForm.lot_id)}">
          </div>
          <div class="field">
            <label for="scan-counted">Counted Physical Qty</label>
            <input type="number" id="scan-counted" class="kiosk-input mono" min="0" step="any" value="${esc(scanForm.counted_qty)}" required>
          </div>
        </div>
      `;
    }
    if (scanCommand === "PackToHandlingUnit") {
      return `
        <div class="form-grid">
          <div class="field">
            <label for="scan-lpn">Handling Unit LPN</label>
            <input type="text" id="scan-lpn" class="kiosk-input mono" value="${esc(scanForm.lpn)}" placeholder="HU-0001" required>
          </div>
          <div class="field">
            <label for="scan-part">Part ID</label>
            <input type="text" id="scan-part" class="kiosk-input mono" value="${esc(scanForm.part_id)}" required>
          </div>
          <div class="field">
            <label for="scan-lot">Lot ID</label>
            <input type="text" id="scan-lot" class="kiosk-input mono" value="${esc(scanForm.lot_id)}">
          </div>
          <div class="field">
            <label for="scan-qty">Qty to Pack</label>
            <input type="number" id="scan-qty" class="kiosk-input mono" min="0.01" step="any" value="${esc(scanForm.qty)}" required>
          </div>
          <div class="field">
            <label for="scan-weight">Net Weight (kg)</label>
            <input type="number" id="scan-weight" class="kiosk-input mono" min="0.01" step="any" value="${esc(scanForm.weight_kg)}" required>
          </div>
        </div>
      `;
    }
    return `
      <div class="form-grid">
        <div class="field">
          <label for="scan-lpn">Handling Unit LPN</label>
          <input type="text" id="scan-lpn" class="kiosk-input mono" value="${esc(scanForm.lpn)}" placeholder="HU-0001" required>
        </div>
        <div class="field">
          <label for="scan-carrier">Carrier</label>
          <input type="text" id="scan-carrier" class="kiosk-input" value="${esc(scanForm.carrier)}" required>
        </div>
        <div class="field">
          <label for="scan-tracking">Tracking / PRO Number</label>
          <input type="text" id="scan-tracking" class="kiosk-input mono" value="${esc(scanForm.tracking_no)}" required>
        </div>
      </div>
    `;
  }

  function renderWmsTab() {
    if (wmsError) {
      return errorBanner(wmsError, { context: "Could not load /api/wms/overview" });
    }
    const w = wmsData || normalizeWms({});
    const occByBin = new Map(w.occupancies.map((o) => [o.bin_id, o]));

    // Group bins by zone
    const binsByZone = new Map();
    for (const b of w.bins) {
      const z = String(b.zone || "bulk_storage");
      if (!binsByZone.has(z)) binsByZone.set(z, []);
      binsByZone.get(z).push(b);
    }
    const orderedZones = [...binsByZone.keys()].sort((a, b) => {
      const ia = ZONE_ORDER.indexOf(a);
      const ib = ZONE_ORDER.indexOf(b);
      if (ia !== -1 && ib !== -1) return ia - ib;
      if (ia !== -1) return -1;
      if (ib !== -1) return 1;
      return a.localeCompare(b);
    });

    const selectedBin = w.bins.find((b) => b.bin_id === selectedBinId) || null;
    const selectedBinSlots = selectedBin
      ? w.slots.filter((s) => (s.key?.bin_id || s.bin_id) === selectedBin.bin_id)
      : [];

    const knownParts = [...new Set([
      ...w.slots.map((s) => s.key?.part_id || s.part_id),
      ...w.bins.map((b) => b.dedicated_part),
    ].filter(Boolean))];

    return `
      <div class="kpi-grid">
        ${kpiCard({ label: "Physical Bins", value: String(w.bins.length), meta: `${orderedZones.length} warehouse zones`, tone: "accent" })}
        ${kpiCard({ label: "Active Stock Slots", value: String(w.slots.length), meta: `${w.occupancies.filter((o) => o.active_slot_count > 0).length} occupied bins`, tone: "info" })}
        ${kpiCard({ label: "Pick Waves", value: String(w.waves.length), meta: `${w.waves.reduce((n, wv) => n + (wv.tasks || []).length, 0)} directed pick tasks` })}
        ${kpiCard({
          label: "SSCC-18 Handling Units",
          value: String(w.handlingUnits.length),
          meta: w.conservationVerified ? "Bin conservation 100% verified" : "Check conservation",
          tone: w.conservationVerified ? "pass" : "warn",
        })}
      </div>

      <!-- Zone / Bin Occupancy Heatmap -->
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Warehouse Zone &amp; Bin Occupancy Heatmap</h2>
            <div class="card-subtitle">Color-coded live weight/volume utilization · Click any bin tile to inspect stock slots and load its barcode</div>
          </div>
          <div class="row" style="gap: 5px;">
            ${badge("Empty", "neutral")}
            ${badge("1-44%", "pass")}
            ${badge("45-74%", "info")}
            ${badge("75-95%", "warn")}
            ${badge(">95%", "danger")}
          </div>
        </div>
        <div class="card-body stack" style="gap: 14px;">
          ${orderedZones.length ? orderedZones.map((zone) => {
            const zBins = binsByZone.get(zone) || [];
            return `
              <div class="wms-zone-group">
                <div class="row-between">
                  <strong style="font-size: 12px; text-transform: uppercase; letter-spacing: 0.05em;">${esc(fmtEnum(zone))}</strong>
                  <span class="mono muted" style="font-size: 11px;">${zBins.length} bin(s)</span>
                </div>
                <div class="wms-bin-grid">
                  ${zBins.map((b) => {
                    const occ = occByBin.get(b.bin_id);
                    const usedW = toNum(occ?.used_weight_kg, 0);
                    const maxW = Math.max(0.001, toNum(b.max_weight_kg, 1));
                    const usedV = toNum(occ?.used_volume_m3, 0);
                    const maxV = Math.max(0.0001, toNum(b.max_volume_m3, 1));
                    const pct = Math.max((usedW / maxW) * 100, (usedV / maxV) * 100);
                    const slotsCount = occ?.active_slot_count ?? w.slots.filter((s) => (s.key?.bin_id || s.bin_id) === b.bin_id).length;
                    const cls = heatClass(pct, slotsCount);
                    const isSel = b.bin_id === selectedBinId;
                    return `
                      <button type="button" class="wms-bin-tile ${cls} ${isSel ? "selected" : ""}" data-wms-bin="${esc(b.bin_id)}">
                        <div class="row-between" style="width: 100%;">
                          <strong class="mono">${esc(b.bin_id)}</strong>
                          ${badge(`ABC ${b.abc_class || "B"}`, "neutral")}
                        </div>
                        <div class="mono" style="font-size: 11px;">
                          ${esc(fmtNum(usedW, 1))} / ${esc(fmtNum(b.max_weight_kg, 0))} kg (${pct.toFixed(0)}%)
                        </div>
                        ${progressBar(pct, { warnAt: 75, dangerAt: 95 })}
                        <div class="row-between muted" style="width: 100%; font-size: 10.5px;">
                          <span class="mono">${slotsCount} slot(s)</span>
                          <span>${b.dedicated_part ? esc(b.dedicated_part) : b.hazmat_allowed ? "Hazmat OK" : `A${esc(b.aisle)}-R${esc(b.rack)}-L${esc(b.level)}`}</span>
                        </div>
                      </button>
                    `;
                  }).join("")}
                </div>
              </div>
            `;
          }).join("") : emptyState("No warehouse bins registered", "GET /api/wms/overview returned zero bins.")}

          ${selectedBin ? `
            <div class="card" style="background: var(--surface-2);">
              <div class="card-header">
                <div>
                  <h3 class="card-title">Selected Bin <span class="mono">${esc(selectedBin.bin_id)}</span></h3>
                  <div class="card-subtitle mono">${esc(selectedBin.barcode)} · ${esc(fmtEnum(selectedBin.zone))} · Plant ${esc(selectedBin.plant)} / SLoc ${esc(selectedBin.storage_location)}</div>
                </div>
                ${badge(`${selectedBinSlots.length} active slot(s)`, "accent")}
              </div>
              <div class="card-body-flush">
                ${selectedBinSlots.length ? `
                  <div class="table-wrap">
                    <table class="data-table">
                      <thead>
                        <tr>
                          <th>Part ID</th>
                          <th>Bucket</th>
                          <th>Lot ID</th>
                          <th class="num">On Hand</th>
                          <th class="num">Reserved</th>
                          <th class="num">Weight</th>
                          <th>Expiry</th>
                        </tr>
                      </thead>
                      <tbody>
                        ${selectedBinSlots.map((s) => `
                          <tr>
                            <td class="mono"><strong>${esc(s.key?.part_id || s.part_id)}</strong></td>
                            <td>${badge(stockBucketLabel(s.key?.bucket || s.bucket), "neutral")}</td>
                            <td class="mono">${esc(s.key?.lot_id || s.lot_id || "—")}</td>
                            <td class="num mono"><strong>${esc(fmtQty(s.qty, s.unit))}</strong></td>
                            <td class="num mono muted">${esc(fmtQty(s.reserved_qty, s.unit))}</td>
                            <td class="num mono">${esc(fmtNum(s.weight_kg, 1))} kg</td>
                            <td class="mono muted">${esc(fmtDate(s.expiry_date))}</td>
                          </tr>
                        `).join("")}
                      </tbody>
                    </table>
                  </div>
                ` : `<div class="card-body muted">Bin is currently empty and ready for directed putaway.</div>`}
              </div>
            </div>
          ` : ""}
        </div>
      </div>

      <!-- Directed Putaway Calculator + Mobile Barcode Scanner -->
      <div class="grid-2">
        <div class="card" style="border-color: var(--accent-border);">
          <div class="card-header">
            <div>
              <h2 class="card-title">Directed Putaway Calculator</h2>
              <div class="card-subtitle">Scores ABC velocity, zone isolation (Q-Stock / Quarantine), hazmat, and weight/volume fit</div>
            </div>
            <div class="row">
              <span class="endpoint-pill">POST /api/wms/putaway</span>
              ${badge("Deterministic Scoring", "accent")}
            </div>
          </div>
          <div class="card-body">
            <form id="wms-putaway-form" class="stack" style="gap: 10px;">
              <div class="form-grid">
                <div class="field">
                  <label for="put-part">Part ID</label>
                  <input type="text" id="put-part" list="wms-part-list" class="kiosk-input mono" value="${esc(putawayForm.part_id)}" required>
                  <datalist id="wms-part-list">
                    ${knownParts.map((p) => `<option value="${esc(p)}"></option>`).join("")}
                  </datalist>
                </div>
                <div class="field">
                  <label for="put-lot">Lot ID</label>
                  <input type="text" id="put-lot" class="kiosk-input mono" value="${esc(putawayForm.lot_id)}">
                </div>
              </div>
              <div class="form-grid">
                <div class="field">
                  <label for="put-qty">Quantity</label>
                  <input type="number" id="put-qty" class="kiosk-input mono" min="0.01" step="any" value="${esc(putawayForm.qty)}" required>
                </div>
                <div class="field">
                  <label for="put-weight">Weight (kg)</label>
                  <input type="number" id="put-weight" class="kiosk-input mono" min="0.01" step="any" value="${esc(putawayForm.weight_kg)}" required>
                </div>
                <div class="field">
                  <label for="put-bucket">Stock Bucket</label>
                  <select id="put-bucket" class="kiosk-select">
                    <option value="unrestricted" ${putawayForm.bucket === "unrestricted" ? "selected" : ""}>Unrestricted</option>
                    <option value="project_q_stock" ${putawayForm.bucket === "project_q_stock" ? "selected" : ""}>Project Q-Stock</option>
                    <option value="quarantine" ${putawayForm.bucket === "quarantine" ? "selected" : ""}>Quarantine</option>
                    <option value="blocked" ${putawayForm.bucket === "blocked" ? "selected" : ""}>Blocked</option>
                  </select>
                </div>
                ${putawayForm.bucket === "project_q_stock" ? `
                  <div class="field">
                    <label for="put-wbs">Project WBS ID</label>
                    <input type="text" id="put-wbs" class="kiosk-input mono" value="${esc(putawayForm.wbs_id || "WBS-CRANE-01")}" required>
                  </div>
                ` : ""}
              </div>
              <div class="row-between">
                <label class="row" style="gap: 6px; cursor: pointer;">
                  <input type="checkbox" id="put-hazmat" ${putawayForm.is_hazmat ? "checked" : ""}>
                  <span>Hazmat / Flammable</span>
                </label>
                <button type="submit" class="btn kiosk-btn btn-primary" ${putawayBusy ? "disabled" : ""}>
                  ${putawayBusy ? "Scoring Bins…" : "Calculate Directed Putaway"}
                </button>
              </div>
            </form>
            ${renderPutawayOutcome()}
          </div>
        </div>

        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Mobile Barcode Scan Terminal</h2>
              <div class="card-subtitle">Execute live RF handheld Putaway, Pick, Cycle Count, Pack-to-HU, and Ship transactions</div>
            </div>
            <div class="row">
              <span class="endpoint-pill">POST /api/wms/scan</span>
              ${badge("GS1-128 / LPN / BIN", "info")}
            </div>
          </div>
          <div class="card-body stack" style="gap: 12px;">
            <form id="wms-scan-form" class="stack" style="gap: 10px;">
              <div class="field">
                <label for="wms-scan-cmd">Scan Transaction Command</label>
                <select id="wms-scan-cmd" class="kiosk-select mono">
                  <option value="ConfirmPutaway" ${scanCommand === "ConfirmPutaway" ? "selected" : ""}>ConfirmPutaway — Put away stock into scanned bin</option>
                  <option value="ConfirmPick" ${scanCommand === "ConfirmPick" ? "selected" : ""}>ConfirmPick — Confirm directed wave pick task</option>
                  <option value="CycleCountScan" ${scanCommand === "CycleCountScan" ? "selected" : ""}>CycleCountScan — Record physical bin cycle count</option>
                  <option value="PackToHandlingUnit" ${scanCommand === "PackToHandlingUnit" ? "selected" : ""}>PackToHandlingUnit — Pack picked items into SSCC-18 HU</option>
                  <option value="ShipHandlingUnit" ${scanCommand === "ShipHandlingUnit" ? "selected" : ""}>ShipHandlingUnit — Ship closed HU &amp; emit manifest</option>
                </select>
              </div>
              ${renderScanFields()}
              <button type="submit" class="btn kiosk-btn btn-primary" ${scanBusy ? "disabled" : ""}>
                ${scanBusy ? "Posting Barcode Scan…" : `Submit ${scanCommand}`}
              </button>
            </form>
            ${scanBanner}
          </div>
        </div>
      </div>

      <!-- Wave Pick-Pack-Ship & SSCC-18 Handling Units -->
      <div class="grid-2">
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Active Pick Waves (${w.waves.length})</h2>
              <div class="card-subtitle">FIFO / FEFO allocated tasks sorted along natural aisle → rack → level walk path</div>
            </div>
          </div>
          <div class="card-body stack" style="gap: 12px;">
            ${w.waves.length ? w.waves.map((wv) => {
              const tasks = wv.tasks || [];
              return `
                <div class="card" style="background: var(--surface-2);">
                  <div class="card-header">
                    <div>
                      <strong class="mono">${esc(wv.wave_id)}</strong>
                      <span class="muted" style="margin-left: 6px; font-size: 11.5px;">Plant ${esc(wv.plant)} · ${esc(fmtDate(wv.planning_date))}</span>
                    </div>
                    <div class="row" style="gap: 5px;">
                      ${badge(String(wv.allocation_strategy || "fifo").toUpperCase(), "info")}
                      ${badge(fmtEnum(wv.status), statusTone(wv.status))}
                    </div>
                  </div>
                  <div class="card-body-flush">
                    ${tasks.length ? `
                      <div class="table-wrap">
                        <table class="data-table">
                          <thead>
                            <tr>
                              <th>Seq / Bin</th>
                              <th>Part / Lot</th>
                              <th class="num">Picked / Plan</th>
                              <th>Status</th>
                              <th>Scan</th>
                            </tr>
                          </thead>
                          <tbody>
                            ${tasks.map((t) => `
                              <tr>
                                <td class="mono">
                                  <div><strong>#${esc(t.sequence)} · ${esc(t.bin_id)}</strong></div>
                                  <div class="muted" style="font-size: 10.5px;">A${esc(t.aisle)}-R${esc(t.rack)}-L${esc(t.level)}</div>
                                </td>
                                <td class="mono">
                                  <div>${esc(t.part_id)}</div>
                                  <div class="muted" style="font-size: 10.5px;">${esc(t.lot_id || "—")}</div>
                                </td>
                                <td class="num mono">${esc(fmtQty(t.picked_qty))} / ${esc(fmtQty(t.planned_qty, t.unit))}</td>
                                <td>${badge(fmtEnum(t.status), statusTone(t.status))}</td>
                                <td>
                                  <button type="button" class="btn btn-subtle btn-xs"
                                    data-prefill-pick-wave="${esc(wv.wave_id)}"
                                    data-prefill-pick-task="${esc(t.task_id)}"
                                    data-prefill-pick-bin="${esc(t.bin_barcode)}"
                                    data-prefill-pick-lot="${esc(t.lot_id || "")}"
                                    data-prefill-pick-qty="${esc(t.planned_qty)}">
                                    Pick
                                  </button>
                                </td>
                              </tr>
                            `).join("")}
                          </tbody>
                        </table>
                      </div>
                    ` : `<div class="card-body muted">No pick tasks released yet.</div>`}
                  </div>
                </div>
              `;
            }).join("") : emptyState("No pick waves in workspace")}
          </div>
        </div>

        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">SSCC-18 Handling Units &amp; LPNs (${w.handlingUnits.length})</h2>
              <div class="card-subtitle">GS1 Mod-10 validated 18-digit SSCC license plates, carton weights, and shipment manifests</div>
            </div>
          </div>
          <div class="card-body-flush">
            ${w.handlingUnits.length ? `
              <div class="table-wrap">
                <table class="data-table">
                  <thead>
                    <tr>
                      <th>LPN / GS1 SSCC-18</th>
                      <th>Type &amp; Dims</th>
                      <th class="num">Gross / Max kg</th>
                      <th>Status / Carrier</th>
                      <th>Scan</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${w.handlingUnits.map((hu) => {
                      const pct = toNum(hu.max_gross_weight_kg, 0) > 0
                        ? (toNum(hu.gross_weight_kg, 0) / toNum(hu.max_gross_weight_kg, 1)) * 100
                        : 0;
                      const dims = hu.dimensions_cm
                        ? `${hu.dimensions_cm.length_cm}×${hu.dimensions_cm.width_cm}×${hu.dimensions_cm.height_cm} cm`
                        : "—";
                      return `
                        <tr>
                          <td class="mono">
                            <div><strong>${esc(hu.lpn)}</strong></div>
                            <div class="text-accent" style="font-size: 11px;">${esc(formatSscc(hu.sscc18))}</div>
                          </td>
                          <td>
                            <div>${badge(fmtEnum(hu.kind), "neutral")} <span class="mono muted" style="font-size: 11px;">${(hu.items || []).length} item(s)</span></div>
                            <div class="mono muted" style="font-size: 11px;">${esc(dims)}</div>
                          </td>
                          <td class="num mono">
                            <div>${esc(fmtNum(hu.gross_weight_kg, 1))} / ${esc(fmtNum(hu.max_gross_weight_kg, 1))}</div>
                            ${progressBar(pct, { warnAt: 80, dangerAt: 100 })}
                          </td>
                          <td>
                            <div>${badge(fmtEnum(hu.status), statusTone(hu.status))}</div>
                            ${hu.carrier ? `<div class="mono muted" style="font-size: 10.5px;">${esc(hu.carrier)} · ${esc(hu.tracking_no || "")}</div>` : ""}
                          </td>
                          <td>
                            <div class="row" style="gap: 4px;">
                              <button type="button" class="btn btn-subtle btn-xs" data-prefill-hu-pack="${esc(hu.lpn)}">Pack</button>
                              <button type="button" class="btn btn-subtle btn-xs" data-prefill-hu-ship="${esc(hu.lpn)}">Ship</button>
                            </div>
                          </td>
                        </tr>
                      `;
                    }).join("")}
                  </tbody>
                </table>
              </div>
            ` : emptyState("No SSCC-18 handling units created yet")}
          </div>
        </div>
      </div>
    `;
  }

  function renderBreakdownOutcome() {
    if (breakdownError) {
      return errorBanner(breakdownError, { context: "Breakdown APS Simulation Failed" });
    }
    if (!breakdownResult) return "";

    const impact = breakdownResult.impact || breakdownResult.ctp_impact || breakdownResult;
    const delayed = Array.isArray(impact.delayed_orders) ? impact.delayed_orders : [];
    const outages = Array.isArray(impact.applied_outages) ? impact.applied_outages : [];
    const exceptions = Array.isArray(impact.outage_exceptions) ? impact.outage_exceptions : [];
    const maxSlip = impact.max_slip_days ?? delayed.reduce((m, d) => Math.max(m, toNum(d.slip_days, 0)), 0);
    const newlyLate = impact.newly_late_orders ?? delayed.filter((d) => d.was_on_time && !d.still_on_time).length;

    return `
      <div class="stack" style="margin-top: 12px; gap: 12px;">
        <div class="verdict-banner ${delayed.length ? "verdict-blocked" : "verdict-pass"}">
          <div>
            <div class="verdict-headline">
              ${delayed.length
                ? `APS FINITE-CAPACITY IMPACT: ${delayed.length} PRODUCTION ORDER(S) SHIFTED (MAX +${maxSlip} DAYS)`
                : "BREAKDOWN RECORDED — ZERO CTP ORDER SLIPPAGE DETECTED"}
            </div>
            <div style="margin-top: 3px;">
              Simulated live via <code>bomcad-mrp::schedule_finite_capacity</code>
              ${impact.planning_date ? ` · Planning Date <strong class="mono">${esc(fmtDate(impact.planning_date))}</strong>` : ""}
              · Newly Late Orders: <strong class="mono">${newlyLate}</strong>
              · Capacity Exceptions: <strong class="mono">${exceptions.length}</strong>
            </div>
          </div>
          <div class="row">
            ${outages.map((o) => badge(`${o.work_center_id}: ${fmtDate(o.start_date)} → ${fmtDate(o.end_date)}`, "danger")).join("")}
          </div>
        </div>

        ${delayed.length ? `
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>
                  <th>Order ID</th>
                  <th>Part ID</th>
                  <th>Requested Due</th>
                  <th>Baseline CTP</th>
                  <th>Revised CTP</th>
                  <th class="num">Slip</th>
                  <th>On-Time Impact</th>
                  <th>Bottleneck WC / MO</th>
                </tr>
              </thead>
              <tbody>
                ${delayed.map((d) => `
                  <tr>
                    <td class="mono">
                      <strong>${esc(d.order_id)}</strong>
                      ${badge(d.is_firm_work_order ? "Firm WO" : "Planned", d.is_firm_work_order ? "accent" : "neutral")}
                    </td>
                    <td class="mono">${esc(d.part_id)}</td>
                    <td class="mono">${esc(fmtDate(d.requested_due_date))}</td>
                    <td class="mono text-pass">${esc(fmtDate(d.baseline_ctp_date))}</td>
                    <td class="mono text-danger"><strong>${esc(fmtDate(d.revised_ctp_date))}</strong></td>
                    <td class="num mono">${badge(`+${d.slip_days}d`, toNum(d.slip_days, 0) > 0 ? "danger" : "neutral")}</td>
                    <td>
                      ${badge(d.was_on_time ? "Was On-Time" : "Was Late", d.was_on_time ? "pass" : "warn")}
                      →
                      ${badge(d.still_on_time ? "Still On-Time" : `Late (+${d.revised_delay_days}d)`, d.still_on_time ? "pass" : "danger")}
                    </td>
                    <td class="mono muted" style="font-size: 11px;">
                      <div>${esc(d.bottleneck_work_center || "—")}</div>
                      <div>${esc((d.causing_maintenance_orders || []).join(", "))}</div>
                    </td>
                  </tr>
                `).join("")}
              </tbody>
            </table>
          </div>
        ` : ""}
      </div>
    `;
  }

  function renderPmTab() {
    if (pmError) {
      return errorBanner(pmError, { context: "Could not load /api/maintenance/overview" });
    }
    const p = pmData || normalizePm({});
    const operational = p.equipment.filter((e) => String(e.status).toLowerCase() === "operational").length;
    const downCount = p.equipment.filter((e) => String(e.status).toLowerCase().includes("breakdown")).length;
    const openOrders = p.orders.filter((o) => !["completed", "cancelled"].includes(String(o.status).toLowerCase())).length;

    return `
      <div class="kpi-grid">
        ${kpiCard({ label: "Plant Equipment", value: String(p.equipment.length), meta: `${operational} operational · ${downCount} down`, tone: downCount > 0 ? "danger" : "pass" })}
        ${kpiCard({ label: "PM Plans Active", value: String(p.pmPlans.length), meta: `${p.dueEvaluations.length} due evaluation(s)`, tone: "info" })}
        ${kpiCard({ label: "Open Maint Orders", value: String(openOrders), meta: `${p.orders.length} total PM / breakdown orders`, tone: openOrders > 0 ? "warn" : "pass" })}
        ${kpiCard({ label: "PM Events Logged", value: String(p.eventCount || p.meterReadings.length), meta: "SAP PM → APS capacity bridge", tone: "accent" })}
      </div>

      <!-- Equipment Cards with Live Runtime-Hour & Cycle Meters -->
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Plant Equipment Fleet &amp; Live Runtime Meters</h2>
            <div class="card-subtitle">Linked directly to <code>bomcad-ops</code> Work Centers and <code>bomcad-mrp</code> finite-capacity APS calendars</div>
          </div>
        </div>
        <div class="card-body">
          ${p.equipment.length ? `
            <div class="pm-equip-grid">
              ${p.equipment.map((eq) => {
                const st = String(eq.status || "operational").toLowerCase();
                const cardCls = st.includes("breakdown") ? "status-down" : st.includes("scheduled_pm") ? "status-pm" : "";
                const linkedPlan = p.pmPlans.find((pl) => pl.equipment_id === eq.equipment_id) || null;
                const dueEval = p.dueEvaluations.find((d) => d.equipment_id === eq.equipment_id) || null;
                const hrInterval = planHourInterval(linkedPlan) ?? toNum(eq.pm_threshold_hours, null);
                const cycInterval = planCycleInterval(linkedPlan) ?? toNum(eq.pm_threshold_cycles, null);
                const hrsSince = linkedPlan
                  ? Math.max(0, toNum(eq.runtime_hours, 0) - toNum(linkedPlan.last_completed_hours, 0))
                  : toNum(eq.runtime_hours, 0);
                const hrPct = hrInterval ? (hrsSince / hrInterval) * 100 : Math.min(100, (toNum(eq.runtime_hours, 0) / 1000) * 100);
                const cycSince = linkedPlan
                  ? Math.max(0, toNum(eq.cycle_count, 0) - toNum(linkedPlan.last_completed_cycles, 0))
                  : toNum(eq.cycle_count, 0);
                const cycPct = cycInterval ? (cycSince / cycInterval) * 100 : null;
                const isPmOverdue =
                  Boolean(dueEval?.is_due || dueEval?.overdue) ||
                  (hrInterval != null && hrInterval > 0 && hrsSince >= hrInterval) ||
                  (eq.pm_threshold_hours != null && toNum(eq.runtime_hours, 0) >= toNum(eq.pm_threshold_hours, Infinity)) ||
                  (cycInterval != null && cycInterval > 0 && cycSince >= cycInterval) ||
                  (eq.pm_threshold_cycles != null && toNum(eq.cycle_count, 0) >= toNum(eq.pm_threshold_cycles, Infinity));

                return `
                  <div class="pm-equip-card ${cardCls}">
                    <div class="row-between">
                      <strong class="mono" style="font-size: 13.5px;">${esc(eq.equipment_id)}</strong>
                      <div class="row" style="gap: 5px;">
                        ${isPmOverdue ? badge("PM Overdue", "warn") : ""}
                        ${badge(fmtEnum(eq.status), statusTone(eq.status))}
                      </div>
                    </div>
                    <div style="font-weight: 600;">${esc(eq.name)}</div>
                    <div class="row" style="gap: 5px;">
                      ${badge(fmtEnum(eq.category), "neutral")}
                      ${badge(`WC ${eq.work_center_id}`, "info")}
                      ${badge(fmtEnum(eq.criticality), statusTone(eq.criticality))}
                    </div>
                    <div class="mono muted" style="font-size: 11px;">
                      Plant ${esc(eq.plant)} · S/N ${esc(eq.serial_no)} · ${esc(eq.manufacturer)}
                    </div>
                    <div class="stack" style="gap: 4px; margin-top: 2px;">
                      <div class="row-between mono" style="font-size: 11.5px;">
                        <span>Runtime Meter</span>
                        <strong>${esc(fmtNum(eq.runtime_hours, 1))} hrs${hrInterval ? ` (${hrsSince.toFixed(0)} / ${hrInterval}h PM)` : ""}</strong>
                      </div>
                      ${progressBar(hrPct, { warnAt: 80, dangerAt: 100 })}
                    </div>
                    <div class="stack" style="gap: 4px;">
                      <div class="row-between mono" style="font-size: 11.5px;">
                        <span>Cycle Counter</span>
                        <strong>${Number(eq.cycle_count || 0).toLocaleString("en-US")}${cycInterval ? ` (${cycSince.toLocaleString("en-US")} / ${cycInterval.toLocaleString("en-US")})` : ""}</strong>
                      </div>
                      ${cycPct !== null ? progressBar(cycPct, { warnAt: 80, dangerAt: 100 }) : ""}
                    </div>
                    <div class="row-between" style="margin-top: 4px;">
                      <span class="mono muted" style="font-size: 10.5px;">Last reading: ${esc(fmtDate(eq.last_meter_date))}</span>
                      <div class="row" style="gap: 5px;">
                        <button type="button" class="btn btn-subtle btn-xs" data-pm-pick-meter="${esc(eq.equipment_id)}">Update Meter</button>
                        <button type="button" class="btn btn-danger btn-xs" data-pm-pick-brk="${esc(eq.equipment_id)}">Breakdown</button>
                      </div>
                    </div>
                  </div>
                `;
              }).join("")}
            </div>
          ` : emptyState("No plant maintenance equipment registered")}
        </div>
      </div>

      <!-- Meter Update Form + Simulate CNC Breakdown -> Live APS Impact -->
      <div class="grid-2">
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Log Runtime Meter Update</h2>
              <div class="card-subtitle">Monotonic runtime hours &amp; cycle delta · Auto-evaluates dual-trigger PM plans</div>
            </div>
            <span class="endpoint-pill">POST /api/maintenance/meter</span>
          </div>
          <div class="card-body stack" style="gap: 10px;">
            <form id="pm-meter-form" class="stack" style="gap: 10px;">
              <div class="field">
                <label for="pm-meter-eq">Equipment ID</label>
                <select id="pm-meter-eq" class="kiosk-select mono">
                  ${p.equipment.map((eq) => `
                    <option value="${esc(eq.equipment_id)}" ${eq.equipment_id === meterForm.equipment_id ? "selected" : ""}>
                      ${esc(eq.equipment_id)} — ${esc(eq.name)} (${esc(fmtNum(eq.runtime_hours, 1))}h)
                    </option>
                  `).join("")}
                </select>
              </div>
              <div class="form-grid">
                <div class="field">
                  <label for="pm-meter-hrs">Delta Runtime Hours</label>
                  <input type="number" id="pm-meter-hrs" class="kiosk-input mono" min="0" step="0.5" value="${esc(meterForm.delta_hours)}" required>
                </div>
                <div class="field">
                  <label for="pm-meter-cyc">Delta Cycles</label>
                  <input type="number" id="pm-meter-cyc" class="kiosk-input mono" min="0" step="1" value="${esc(meterForm.delta_cycles)}" required>
                </div>
              </div>
              <button type="submit" class="btn kiosk-btn btn-primary" ${meterBusy ? "disabled" : ""}>
                ${meterBusy ? "Recording Meter & Evaluating PM…" : "Record Meter Reading & Evaluate Due PM"}
              </button>
            </form>
            ${meterBanner}
          </div>
        </div>

        <div class="card" style="border-color: var(--danger-border);">
          <div class="card-header">
            <div>
              <h2 class="card-title">Simulate CNC Breakdown → Live APS Impact</h2>
              <div class="card-subtitle">Injects real WorkCenter outage into <code>bomcad-mrp</code> finite-capacity APS and computes exact shifted CTP dates</div>
            </div>
            <div class="row">
              <span class="endpoint-pill">POST /api/maintenance/breakdown</span>
              ${badge("Live APS Bridge", "danger")}
            </div>
          </div>
          <div class="card-body stack" style="gap: 10px;">
            <form id="pm-breakdown-form" class="stack" style="gap: 10px;">
              <div class="form-grid">
                <div class="field">
                  <label for="pm-brk-eq">Target Equipment</label>
                  <select id="pm-brk-eq" class="kiosk-select mono">
                    ${p.equipment.map((eq) => `
                      <option value="${esc(eq.equipment_id)}" ${eq.equipment_id === breakdownForm.equipment_id ? "selected" : ""}>
                        ${esc(eq.equipment_id)} (${esc(eq.work_center_id)})
                      </option>
                    `).join("")}
                  </select>
                </div>
                <div class="field">
                  <label for="pm-brk-dur">Outage Duration (hours)</label>
                  <input type="number" id="pm-brk-dur" class="kiosk-input mono" min="1" step="1" value="${esc(breakdownForm.duration_hours)}" required>
                </div>
              </div>
              <div class="field">
                <label for="pm-brk-reason">Failure Mode / Breakdown Reason</label>
                <input type="text" id="pm-brk-reason" class="kiosk-input" value="${esc(breakdownForm.reason)}" required>
              </div>
              <button type="submit" class="btn kiosk-btn btn-danger" id="pm-simulate-breakdown-btn" ${breakdownBusy ? "disabled" : ""}>
                ${breakdownBusy ? "Running Live APS Simulation…" : "Simulate CNC Breakdown → Live APS Impact"}
              </button>
            </form>
          </div>
        </div>
      </div>

      ${renderBreakdownOutcome()}

      <!-- Maintenance Orders & PM Plans -->
      <div class="grid-2">
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Maintenance &amp; Breakdown Orders (${p.orders.length})</h2>
              <div class="card-subtitle">Spawned preventive orders and active unplanned breakdown orders</div>
            </div>
          </div>
          <div class="card-body-flush">
            ${p.orders.length ? `
              <div class="table-wrap">
                <table class="data-table">
                  <thead>
                    <tr>
                      <th>Order / Kind</th>
                      <th>Equipment / WC</th>
                      <th>Window</th>
                      <th class="num">Downtime</th>
                      <th class="num">Cost</th>
                      <th>Status</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${p.orders.map((o) => `
                      <tr>
                        <td class="mono">
                          <div><strong>${esc(o.order_id)}</strong></div>
                          <div>${badge(fmtEnum(o.kind), statusTone(o.kind))}</div>
                        </td>
                        <td class="mono">
                          <div>${esc(o.equipment_id)}</div>
                          <div class="muted" style="font-size: 11px;">WC ${esc(o.work_center_id)}</div>
                        </td>
                        <td class="mono" style="font-size: 11px;">${esc(fmtDate(o.scheduled_start))} → ${esc(fmtDate(o.scheduled_end))}</td>
                        <td class="num mono">${esc(o.estimated_downtime_minutes)}m</td>
                        <td class="num mono">${esc(fmtMoney(o.total_maintenance_cost, o.currency))}</td>
                        <td>${badge(fmtEnum(o.status), statusTone(o.status))}</td>
                      </tr>
                    `).join("")}
                  </tbody>
                </table>
              </div>
            ` : emptyState("No maintenance orders recorded")}
          </div>
        </div>

        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Preventive Maintenance Plans (${p.pmPlans.length})</h2>
              <div class="card-subtitle">Dual-trigger calendar, runtime-hour, and cycle-count rules</div>
            </div>
          </div>
          <div class="card-body-flush">
            ${p.pmPlans.length ? `
              <div class="table-wrap">
                <table class="data-table">
                  <thead>
                    <tr>
                      <th>Plan ID &amp; Name</th>
                      <th>Equipment</th>
                      <th>Trigger Rule</th>
                      <th class="num">Est Downtime</th>
                      <th>Last Service</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${p.pmPlans.map((pl) => `
                      <tr>
                        <td>
                          <div class="mono"><strong>${esc(pl.plan_id)}</strong></div>
                          <div class="muted" style="font-size: 11.5px;">${esc(pl.name)}</div>
                        </td>
                        <td class="mono">${esc(pl.equipment_id)}</td>
                        <td class="mono" style="font-size: 11.5px;">${esc(formatTrigger(pl.trigger))}</td>
                        <td class="num mono">${esc(pl.estimated_downtime_minutes)}m</td>
                        <td class="mono muted" style="font-size: 11px;">${esc(fmtDate(pl.last_completed_date))} · ${esc(fmtNum(pl.last_completed_hours, 0))}h</td>
                      </tr>
                    `).join("")}
                  </tbody>
                </table>
              </div>
            ` : emptyState("No PM plans configured")}
          </div>
        </div>
      </div>
    `;
  }

  function render() {
    stage.innerHTML = `
      <div class="view-header">
        <div>
          <h1 class="view-title">WMS Barcode &amp; Plant Maintenance</h1>
          <p class="view-subtitle">
            Bin occupancy heatmap, directed putaway scoring, FIFO/FEFO wave pick-pack-ship (SSCC-18), RF barcode scanning, and SAP PM → APS breakdown simulation
          </p>
        </div>
        <div class="view-actions">
          <div class="segmented" role="tablist" aria-label="WMS and PM sub-tabs">
            <button type="button" class="${activeTab === "wms" ? "active" : ""}" data-wmspm-tab="wms">
              Warehouse (WMS)
            </button>
            <button type="button" class="${activeTab === "pm" ? "active" : ""}" data-wmspm-tab="pm">
              Plant Maintenance (PM)
            </button>
          </div>
        </div>
      </div>

      ${activeTab === "wms" ? renderWmsTab() : renderPmTab()}
    `;

    // Wire tab switcher
    stage.querySelectorAll("[data-wmspm-tab]").forEach((btn) => {
      btn.addEventListener("click", () => {
        activeTab = btn.dataset.wmspmTab;
        render();
      });
    });

    // Wire WMS heatmap & forms
    stage.querySelectorAll("[data-wms-bin]").forEach((tile) => {
      tile.addEventListener("click", () => {
        selectedBinId = tile.dataset.wmsBin;
        const bin = (wmsData?.bins || []).find((b) => b.bin_id === selectedBinId);
        if (bin) {
          scanForm.bin_barcode = bin.barcode || `BOMCAD:BIN:${bin.plant}:${bin.bin_id}`;
        }
        render();
      });
    });

    stage.querySelector("#wms-use-putaway-bin")?.addEventListener("click", (ev) => {
      const bc = ev.currentTarget.dataset.barcode;
      if (bc) {
        scanCommand = "ConfirmPutaway";
        scanForm.bin_barcode = bc;
        scanForm.part_id = putawayForm.part_id;
        scanForm.lot_id = putawayForm.lot_id;
        scanForm.qty = putawayForm.qty;
        scanForm.weight_kg = putawayForm.weight_kg;
        ctx.toast(`Loaded ${bc} into barcode scan form`, "pass");
        render();
      }
    });

    stage.querySelector("#put-bucket")?.addEventListener("change", (ev) => {
      putawayForm.bucket = ev.target.value;
      render();
    });

    stage.querySelector("#wms-putaway-form")?.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      if (putawayBusy) return;
      putawayForm = {
        ...putawayForm,
        part_id: stage.querySelector("#put-part")?.value?.trim() || "",
        lot_id: stage.querySelector("#put-lot")?.value?.trim() || "",
        qty: stage.querySelector("#put-qty")?.value || "1",
        weight_kg: stage.querySelector("#put-weight")?.value || "1",
        bucket: stage.querySelector("#put-bucket")?.value || "unrestricted",
        wbs_id: stage.querySelector("#put-wbs")?.value?.trim() || putawayForm.wbs_id || "WBS-CRANE-01",
        is_hazmat: Boolean(stage.querySelector("#put-hazmat")?.checked),
      };
      putawayBusy = true;
      putawayError = null;
      render();
      try {
        const bucketPayload =
          putawayForm.bucket === "project_q_stock"
            ? `project_q_stock:${putawayForm.wbs_id || "WBS-CRANE-01"}`
            : putawayForm.bucket;
        const res = await ctx.api.wmsPutaway({
          part_id: putawayForm.part_id,
          lot_id: putawayForm.lot_id || undefined,
          qty: Number(putawayForm.qty),
          weight_kg: Number(putawayForm.weight_kg),
          bucket: bucketPayload,
          is_hazmat: putawayForm.is_hazmat,
        });
        if (isStale()) return;
        putawayResult = res;
        putawayBusy = false;
        render();
      } catch (err) {
        if (isStale()) return;
        putawayError = err;
        putawayBusy = false;
        render();
      }
    });

    stage.querySelector("#wms-scan-cmd")?.addEventListener("change", (ev) => {
      scanCommand = ev.target.value;
      scanBanner = "";
      render();
    });

    stage.querySelector("#wms-scan-form")?.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      if (scanBusy) return;
      let payload = { command: scanCommand };
      if (scanCommand === "ConfirmPutaway") {
        scanForm.bin_barcode = stage.querySelector("#scan-bin")?.value?.trim() || "";
        scanForm.part_id = stage.querySelector("#scan-part")?.value?.trim() || "";
        scanForm.lot_id = stage.querySelector("#scan-lot")?.value?.trim() || "";
        scanForm.qty = stage.querySelector("#scan-qty")?.value || "1";
        scanForm.weight_kg = stage.querySelector("#scan-weight")?.value || "1";
        payload = {
          command: "ConfirmPutaway",
          bin_barcode: scanForm.bin_barcode,
          part_id: scanForm.part_id,
          lot_id: scanForm.lot_id || undefined,
          qty: Number(scanForm.qty),
          weight_kg: Number(scanForm.weight_kg),
        };
      } else if (scanCommand === "ConfirmPick") {
        scanForm.wave_id = stage.querySelector("#scan-wave")?.value?.trim() || "";
        scanForm.task_id = stage.querySelector("#scan-task")?.value?.trim() || "";
        scanForm.bin_barcode = stage.querySelector("#scan-bin")?.value?.trim() || "";
        scanForm.lot_id = stage.querySelector("#scan-lot")?.value?.trim() || "";
        scanForm.qty = stage.querySelector("#scan-qty")?.value || "1";
        payload = {
          command: "ConfirmPick",
          wave_id: scanForm.wave_id,
          task_id: scanForm.task_id,
          scanned_bin_barcode: scanForm.bin_barcode,
          scanned_lot_id: scanForm.lot_id || undefined,
          qty: Number(scanForm.qty),
        };
      } else if (scanCommand === "CycleCountScan") {
        scanForm.bin_barcode = stage.querySelector("#scan-bin")?.value?.trim() || "";
        scanForm.part_id = stage.querySelector("#scan-part")?.value?.trim() || "";
        scanForm.lot_id = stage.querySelector("#scan-lot")?.value?.trim() || "";
        scanForm.counted_qty = stage.querySelector("#scan-counted")?.value || "0";
        payload = {
          command: "CycleCountScan",
          bin_barcode: scanForm.bin_barcode,
          part_id: scanForm.part_id,
          lot_id: scanForm.lot_id || undefined,
          counted_qty: Number(scanForm.counted_qty),
        };
      } else if (scanCommand === "PackToHandlingUnit") {
        scanForm.lpn = stage.querySelector("#scan-lpn")?.value?.trim() || "";
        scanForm.part_id = stage.querySelector("#scan-part")?.value?.trim() || "";
        scanForm.lot_id = stage.querySelector("#scan-lot")?.value?.trim() || "";
        scanForm.qty = stage.querySelector("#scan-qty")?.value || "1";
        scanForm.weight_kg = stage.querySelector("#scan-weight")?.value || "1";
        payload = {
          command: "PackToHandlingUnit",
          lpn: scanForm.lpn,
          part_id: scanForm.part_id,
          lot_id: scanForm.lot_id || undefined,
          qty: Number(scanForm.qty),
          weight_kg: Number(scanForm.weight_kg),
        };
      } else {
        scanForm.lpn = stage.querySelector("#scan-lpn")?.value?.trim() || "";
        scanForm.carrier = stage.querySelector("#scan-carrier")?.value?.trim() || "";
        scanForm.tracking_no = stage.querySelector("#scan-tracking")?.value?.trim() || "";
        payload = {
          command: "ShipHandlingUnit",
          lpn: scanForm.lpn,
          carrier: scanForm.carrier,
          tracking_no: scanForm.tracking_no,
        };
      }

      scanBusy = true;
      scanBanner = "";
      render();
      try {
        const res = await ctx.api.wmsScan(payload);
        if (isStale()) return;
        scanBusy = false;
        const emittedNote = res?.events_emitted != null ? ` (${res.events_emitted} event(s), conservation ${res.conservation_verified !== false ? "verified" : "flagged"})` : "";
        scanBanner = banner({
          tone: "pass",
          title: `WMS ${scanCommand} Committed`,
          message: (res?.summary || res?.message || `Live barcode transaction persisted to EventStore`) + emittedNote,
        });
        ctx.toast(`WMS ${scanCommand} succeeded`, "pass");
        await loadAll();
        if (!isStale()) render();
      } catch (err) {
        if (isStale()) return;
        scanBusy = false;
        scanBanner = errorBanner(err, { context: `WMS ${scanCommand} Rejected` });
        render();
      }
    });

    stage.querySelectorAll("[data-prefill-pick-task]").forEach((btn) => {
      btn.addEventListener("click", () => {
        scanCommand = "ConfirmPick";
        scanForm.wave_id = btn.dataset.prefillPickWave || "";
        scanForm.task_id = btn.dataset.prefillPickTask || "";
        scanForm.bin_barcode = btn.dataset.prefillPickBin || "";
        scanForm.lot_id = btn.dataset.prefillPickLot || "";
        scanForm.qty = btn.dataset.prefillPickQty || "1";
        ctx.toast(`Pre-filled Pick Scan for ${scanForm.task_id}`);
        render();
      });
    });

    stage.querySelectorAll("[data-prefill-hu-pack]").forEach((btn) => {
      btn.addEventListener("click", () => {
        scanCommand = "PackToHandlingUnit";
        scanForm.lpn = btn.dataset.prefillHuPack || "";
        ctx.toast(`Pre-filled Pack Scan for ${scanForm.lpn}`);
        render();
      });
    });

    stage.querySelectorAll("[data-prefill-hu-ship]").forEach((btn) => {
      btn.addEventListener("click", () => {
        scanCommand = "ShipHandlingUnit";
        scanForm.lpn = btn.dataset.prefillHuShip || "";
        ctx.toast(`Pre-filled Ship Scan for ${scanForm.lpn}`);
        render();
      });
    });

    // Wire Plant Maintenance controls
    stage.querySelectorAll("[data-pm-pick-meter]").forEach((btn) => {
      btn.addEventListener("click", () => {
        meterForm.equipment_id = btn.dataset.pmPickMeter;
        render();
      });
    });

    stage.querySelectorAll("[data-pm-pick-brk]").forEach((btn) => {
      btn.addEventListener("click", () => {
        breakdownForm.equipment_id = btn.dataset.pmPickBrk;
        render();
      });
    });

    stage.querySelector("#pm-meter-form")?.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      if (meterBusy) return;
      meterForm = {
        equipment_id: stage.querySelector("#pm-meter-eq")?.value || meterForm.equipment_id,
        delta_hours: stage.querySelector("#pm-meter-hrs")?.value || "0",
        delta_cycles: stage.querySelector("#pm-meter-cyc")?.value || "0",
      };
      meterBusy = true;
      meterBanner = "";
      render();
      try {
        const res = await ctx.api.maintenanceMeter({
          equipment_id: meterForm.equipment_id,
          delta_hours: Number(meterForm.delta_hours),
          delta_cycles: Number(meterForm.delta_cycles),
        });
        if (isStale()) return;
        meterBusy = false;
        const spawned = res?.spawned_orders?.length ?? res?.due_orders?.length ?? 0;
        const hrs = res?.equipment?.runtime_hours ?? res?.cumulative_hours ?? "";
        meterBanner = banner({
          tone: spawned > 0 ? "warn" : "pass",
          title: `Meter Updated for ${meterForm.equipment_id}`,
          message: `${hrs ? `New runtime: ${hrs} hrs. ` : ""}${spawned > 0 ? `${spawned} due PM order(s) auto-spawned!` : "Evaluated all linked PM plans."}`,
        });
        ctx.toast(`Meter updated: ${meterForm.equipment_id}`, "pass");
        await loadAll();
        if (!isStale()) render();
      } catch (err) {
        if (isStale()) return;
        meterBusy = false;
        meterBanner = errorBanner(err, { context: "Meter Reading Rejected" });
        render();
      }
    });

    stage.querySelector("#pm-breakdown-form")?.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      if (breakdownBusy) return;
      breakdownForm = {
        equipment_id: stage.querySelector("#pm-brk-eq")?.value || breakdownForm.equipment_id,
        duration_hours: stage.querySelector("#pm-brk-dur")?.value || "24",
        reason: stage.querySelector("#pm-brk-reason")?.value?.trim() || "Unplanned machine breakdown",
      };
      breakdownBusy = true;
      breakdownError = null;
      render();
      try {
        const res = await ctx.api.maintenanceBreakdown({
          equipment_id: breakdownForm.equipment_id,
          duration_hours: Number(breakdownForm.duration_hours),
          reason: breakdownForm.reason,
        });
        if (isStale()) return;
        breakdownResult = res;
        breakdownBusy = false;
        ctx.toast(`APS breakdown impact simulated for ${breakdownForm.equipment_id}`, "pass");
        await loadAll();
        if (!isStale()) render();
      } catch (err) {
        if (isStale()) return;
        breakdownError = err;
        breakdownBusy = false;
        render();
      }
    });
  }

  await loadAll();
  if (!isStale()) render();
}
