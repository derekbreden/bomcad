// View 2: 3D Variant CPQ Configurator
// Live endpoints: GET /api/configurator/families + POST /api/configurator/configure
// Embeds live <bomcad-viewer> loading real generated `.mesh` scenes + real bomcad-fit checks.

import {
  esc,
  fmtEnum,
  fmtMm,
  fmtMm3,
  fmtMoney,
  fmtNum,
  fmtPct,
  fmtQty,
  pick,
  resolveMeshUrl,
  toNum,
  unwrapCharValue,
} from "../lib/format.js";
import {
  badge,
  bindViewerTelemetry,
  emptyState,
  errorBanner,
  kpiCard,
  partLink,
  viewerHostHtml,
} from "../lib/ui.js";

// One-click quick presets that populate the form controls and trigger a REAL POST /api/configurator/configure.
const QUICK_PRESETS = {
  "VT-MCR": [
    {
      id: "vt-valid-atex",
      label: "Valid ATEX 600mm Reel",
      tone: "pass",
      selections: {
        drum_diameter_mm: 600,
        motor_frame: "IEC100",
        bracket_profile: "Standard",
        travel_length_m: 80,
        voltage: "400V",
        slip_ring_poles: 8,
        atex_zone: "Zone1",
      },
    },
    {
      id: "vt-clash-compact",
      label: "Clashing IEC132 + Compact 400mm Reel",
      tone: "danger",
      selections: {
        drum_diameter_mm: 400,
        motor_frame: "IEC132",
        bracket_profile: "Compact",
        travel_length_m: 45,
        voltage: "400V",
        slip_ring_poles: 4,
        atex_zone: "None",
      },
    },
  ],
  "HSM-CFG": [
    {
      id: "hsm-valid-360",
      label: "Valid 360mm Soda Dispenser",
      tone: "pass",
      selections: {
        flavors: 4,
        carbonator: "Integrated",
        chassis_depth_mm: 360,
        voltage: "120V",
        finish: "BrushedSteel",
      },
    },
    {
      id: "hsm-clash-280",
      label: "Clashing 280mm Integrated Soda Dispenser",
      tone: "danger",
      selections: {
        flavors: 4,
        carbonator: "Integrated",
        chassis_depth_mm: 280,
        voltage: "120V",
        finish: "MatteBlack",
      },
    },
  ],
};

function defaultSelectionForChar(def) {
  if (def.default !== undefined && def.default !== null) {
    return unwrapCharValue(def.default);
  }
  const ch = def.characteristic || def;
  const kind = ch.type || ch.kind;
  const dom = ch.domain ?? ch;
  if (kind === "enum") {
    const opts = Array.isArray(dom) ? dom : (dom.options || []);
    return opts[0] ?? "";
  }
  if (kind === "int_range") {
    return Number(dom.min ?? 0);
  }
  if (kind === "decimal_range") {
    return Number(dom.min ?? 0);
  }
  if (kind === "bool") {
    return false;
  }
  return "";
}

function familyKey(family) {
  return family?.family_id || family?.family_code || family?.id || "";
}

function initSelectionsForFamily(family) {
  const familyCode = familyKey(family);
  const preset = QUICK_PRESETS[familyCode]?.[0];
  const out = {};
  for (const def of family.characteristics || []) {
    if (preset && def.name in preset.selections) {
      out[def.name] = preset.selections[def.name];
    } else {
      out[def.name] = defaultSelectionForChar(def);
    }
  }
  return out;
}

function renderCharacteristicControl(def, currentVal) {
  const ch = def.characteristic || def;
  const kind = ch.type || ch.kind;
  const dom = ch.domain ?? ch;
  const unit = def.unit ? `<span class="field-hint">${esc(def.unit)}</span>` : "";

  if (kind === "enum") {
    const opts = Array.isArray(dom) ? dom : (dom.options || []);
    if (opts.length <= 4) {
      return `
        <div class="field">
          <label><span>${esc(def.label || def.name)}</span>${unit}</label>
          <div class="segmented" data-char-group="${esc(def.name)}">
            ${opts.map((opt) => `
              <button type="button" class="${String(currentVal) === String(opt) ? "active" : ""}" data-char-name="${esc(def.name)}" data-char-type="enum" data-char-val="${esc(opt)}">
                ${esc(opt)}
              </button>
            `).join("")}
          </div>
        </div>
      `;
    }
    return `
      <div class="field">
        <label for="cpq-${esc(def.name)}"><span>${esc(def.label || def.name)}</span>${unit}</label>
        <select id="cpq-${esc(def.name)}" data-char-input="${esc(def.name)}" data-char-type="enum">
          ${opts.map((opt) => `<option value="${esc(opt)}" ${String(currentVal) === String(opt) ? "selected" : ""}>${esc(opt)}</option>`).join("")}
        </select>
      </div>
    `;
  }

  if (kind === "int_range") {
    const min = Number(dom.min ?? 0);
    const max = Number(dom.max ?? 100);
    const step = Math.max(1, Number(dom.step ?? 1));
    const count = Math.floor((max - min) / step) + 1;
    if (count > 0 && count <= 5) {
      const vals = [];
      for (let v = min; v <= max; v += step) vals.push(v);
      return `
        <div class="field">
          <label><span>${esc(def.label || def.name)}</span>${unit}</label>
          <div class="segmented" data-char-group="${esc(def.name)}">
            ${vals.map((v) => `
              <button type="button" class="${Number(currentVal) === v ? "active" : ""}" data-char-name="${esc(def.name)}" data-char-type="int" data-char-val="${v}">
                ${v}${def.unit ? ` ${esc(def.unit)}` : ""}
              </button>
            `).join("")}
          </div>
        </div>
      `;
    }
    return `
      <div class="field">
        <label for="cpq-${esc(def.name)}">
          <span>${esc(def.label || def.name)}</span>
          <span class="field-hint" id="cpq-val-${esc(def.name)}">${esc(currentVal)}${def.unit ? ` ${esc(def.unit)}` : ""}</span>
        </label>
        <div class="range-row">
          <input type="range" id="cpq-${esc(def.name)}" min="${min}" max="${max}" step="${step}" value="${esc(currentVal)}" data-char-input="${esc(def.name)}" data-char-type="int">
          <input type="number" style="width: 78px;" min="${min}" max="${max}" step="${step}" value="${esc(currentVal)}" data-char-sync="${esc(def.name)}" data-char-type="int">
        </div>
      </div>
    `;
  }

  if (kind === "decimal_range") {
    const min = dom.min ?? "0";
    const max = dom.max ?? "100";
    const step = Number(dom.step) > 0 ? dom.step : "any";
    return `
      <div class="field">
        <label for="cpq-${esc(def.name)}"><span>${esc(def.label || def.name)}</span>${unit}</label>
        <input type="number" id="cpq-${esc(def.name)}" min="${esc(min)}" max="${esc(max)}" step="${esc(step)}" value="${esc(currentVal)}" data-char-input="${esc(def.name)}" data-char-type="decimal">
      </div>
    `;
  }

  if (kind === "bool") {
    return `
      <div class="field">
        <label style="justify-content: flex-start; gap: 8px; cursor: pointer;">
          <input type="checkbox" ${currentVal ? "checked" : ""} data-char-input="${esc(def.name)}" data-char-type="bool">
          <span>${esc(def.label || def.name)}</span>
        </label>
      </div>
    `;
  }

  return `
    <div class="field">
      <label for="cpq-${esc(def.name)}"><span>${esc(def.label || def.name)}</span>${unit}</label>
      <input type="text" id="cpq-${esc(def.name)}" value="${esc(currentVal)}" data-char-input="${esc(def.name)}" data-char-type="text">
    </div>
  `;
}

export async function renderConfigurator(stage, ctx, isStale) {
  let rawFamilies;
  try {
    rawFamilies = await ctx.api.configuratorFamilies();
  } catch (err) {
    if (!isStale()) {
      stage.innerHTML = errorBanner(err, { context: "Could not load /api/configurator/families" });
    }
    return;
  }
  if (isStale()) return;

  const families = Array.isArray(rawFamilies) ? rawFamilies : (rawFamilies?.families || []);
  if (!families.length) {
    stage.innerHTML = emptyState("No configurable product families available", "The server returned no product models from /api/configurator/families.");
    return;
  }

  let activeFamilyCode = familyKey(families[0]);
  let selections = initSelectionsForFamily(families[0]);
  let lastQuote = null;
  let lastError = null;
  let isConfiguring = false;
  let configureSeq = 0;
  let activeDetailTab = "fit";

  const currentFamily = () => families.find((f) => familyKey(f) === activeFamilyCode) || families[0];

  const renderVerdict = () => {
    if (isConfiguring) {
      return `
        <div class="verdict-banner verdict-evaluating" role="status" aria-live="polite">
          <div>
            <div class="verdict-headline">Evaluating 3D fit for selected configuration…</div>
            <div style="margin-top: 3px;">
              Solving declarative constraints, rebuilding watertight parametric solids, and running live <code>bomcad-fit</code> clearance checks.
            </div>
          </div>
          <div class="row">
            <div class="spinner"></div>
            ${badge("Evaluating", "info")}
          </div>
        </div>
      `;
    }
    if (lastError) {
      return errorBanner(lastError, { context: "Configuration / Verification Request Failed" });
    }
    if (!lastQuote) {
      return emptyState("Configure parameters to run live 3D verification", "Click any preset or Verify & Quote to generate a live 3D .mesh and run bomcad-fit.");
    }

    const status = String(lastQuote.status || "").toLowerCase();
    const violations = lastQuote.violations || [];
    const fitResults = lastQuote.fit_results || [];
    const worstFit = fitResults.reduce((acc, f) => {
      if (!acc) return f;
      return toNum(f.gap_mm, Infinity) < toNum(acc.gap_mm, Infinity) ? f : acc;
    }, null);

    if (status === "verified") {
      return `
        <div class="verdict-banner verdict-pass">
          <div>
            <div class="verdict-headline">VERIFIED — READY TO QUOTE</div>
            <div style="margin-top: 3px;">
              All ${fitResults.length} real 3D <code>bomcad-fit</code> clearance checks passed.
              ${worstFit ? `Tightest gap: <strong class="mono">${esc(fmtMm(worstFit.gap_mm))}</strong> (${esc(worstFit.name || worstFit.spec_id)}).` : ""}
            </div>
          </div>
          <div class="row">
            ${badge("0 Clashes", "pass")}
            ${lastQuote.quote_id ? badge(`Quote ${String(lastQuote.quote_id).slice(0, 8)}`, "neutral") : ""}
          </div>
        </div>
      `;
    }

    if (status === "blocked_by_geometry") {
      const topViolation = violations[0] || fitResults.find((f) => f.passed === false);
      return `
        <div class="verdict-banner verdict-blocked">
          <div>
            <div class="verdict-headline">BLOCKED BY 3D GEOMETRY — QUOTE REJECTED</div>
            <div style="margin-top: 4px;">
              ${topViolation
                ? `<strong>${esc(topViolation.name || topViolation.spec_id)}</strong>: measured gap <strong class="mono">${esc(fmtMm(topViolation.gap_mm))}</strong>, interference <strong class="mono">${esc(fmtMm3(topViolation.interference_mm3))}</strong>.`
                : "Live 3D bomcad-fit detected geometric interference."}
            </div>
            ${topViolation?.recommendation ? `<div style="margin-top: 4px; font-size: 12px;"><strong>Remediation:</strong> ${esc(topViolation.recommendation)}</div>` : ""}
          </div>
          <div class="row">
            ${badge(`${violations.length || fitResults.filter((f) => !f.passed).length} 3D Clash(es)`, "danger")}
          </div>
        </div>
      `;
    }

    return `
      <div class="verdict-banner verdict-invalid">
        <div>
          <div class="verdict-headline">INVALID CONSTRAINTS</div>
          <div style="margin-top: 4px;">
            ${violations.length
              ? violations.map((v) => `<div>• <strong>${esc(v.rule_id || v.spec_id || "Rule")}</strong>: ${esc(v.explanation || v.message || v.summary || JSON.stringify(v))}</div>`).join("")
              : esc(lastQuote.error || "Declarative constraint solver rejected this combination.")}
          </div>
        </div>
        ${badge("Constraint Violation", "warn")}
      </div>
    `;
  };

  const renderCommercialSummary = () => {
    if (!lastQuote) return "";
    const pricing = lastQuote.pricing || lastQuote.manufacturing?.pricing || {};
    const ccy = pricing.currency || pick(lastQuote.unit_cost, "currency") || pick(lastQuote.selling_price, "currency") || "USD";
    const unitCost = lastQuote.unit_cost ?? pricing.total_cost;
    const sellPrice = lastQuote.selling_price ?? pricing.list_price;
    const marginPct = lastQuote.margin_pct ?? pricing.margin_percent;
    const leadDays = lastQuote.lead_days ?? lastQuote.manufacturing?.total_lead_days;
    const matCost = pricing.material_cost ?? lastQuote.bom?.total_material_cost;
    const convCost = pricing.conversion_cost;

    return `
      <div class="kpi-grid">
        ${kpiCard({
          label: "Selling / List Price",
          value: sellPrice != null ? fmtMoney(sellPrice, ccy) : "—",
          meta: pricing.base_price != null ? `Base ${fmtMoney(pricing.base_price, ccy)}` : "Configured variant price",
          tone: "accent",
        })}
        ${kpiCard({
          label: "Exploded Unit Cost",
          value: unitCost != null ? fmtMoney(unitCost, ccy) : "—",
          meta: matCost != null && convCost != null
            ? `Mat ${fmtMoney(matCost, ccy)} + Conv ${fmtMoney(convCost, ccy)}`
            : "Super-BOM + Super-Routing rollup",
        })}
        ${kpiCard({
          label: "Gross Margin",
          value: marginPct != null ? fmtPct(marginPct, 1) : "—",
          meta: pricing.gross_margin != null ? fmtMoney(pricing.gross_margin, ccy) : "Live variant margin",
          tone: toNum(marginPct, 0) >= 25 ? "pass" : "warn",
        })}
        ${kpiCard({
          label: "Total Lead Time",
          value: leadDays != null ? `${fmtNum(leadDays, 0)} d` : "—",
          meta: lastQuote.manufacturing?.shop_lead_days != null
            ? `Shop ${lastQuote.manufacturing.shop_lead_days}d · Procure ${lastQuote.bom?.max_procurement_lead_days ?? "—"}d`
            : "Procurement + shop routing",
          tone: "info",
        })}
      </div>
    `;
  };

  const renderDetailsTabContent = () => {
    if (!lastQuote) {
      return emptyState("Awaiting live configuration result", "Select parameters on the left to inspect clearances, BOM, and routing.");
    }

    if (activeDetailTab === "fit") {
      const fits = lastQuote.fit_results || [];
      if (!fits.length) {
        return emptyState("No 3D fit checks returned", "Constraint-invalid configurations stop before 3D geometry verification.");
      }
      return `
        <div class="table-wrap">
          <table class="data-table">
            <thead>
              <tr>
                <th>Check ID</th>
                <th>Clearance Pair</th>
                <th>State</th>
                <th class="num">Measured Gap</th>
                <th class="num">Min Req</th>
                <th class="num">Interference</th>
                <th>Verdict</th>
              </tr>
            </thead>
            <tbody>
              ${fits.map((f, idx) => {
                const pairA = Array.isArray(f.side_a) ? f.side_a.join("+") : String(f.side_a || "");
                const pairB = Array.isArray(f.side_b) ? f.side_b.join("+") : String(f.side_b || "");
                const passed = Boolean(f.passed);
                return `
                  <tr class="clickable" data-fit-idx="${idx}" title="Click to isolate this pair in 3D viewer">
                    <td class="mono">${esc(f.spec_id || `FIT-${idx + 1}`)}</td>
                    <td>
                      <div><strong>${esc(f.name || `${pairA} ↔ ${pairB}`)}</strong></div>
                      <div class="mono muted" style="font-size: 11px;">${esc(pairA)} ↔ ${esc(pairB)}</div>
                    </td>
                    <td class="mono">${esc(f.fit_state || "—")}</td>
                    <td class="num mono ${passed ? "text-pass" : "text-danger"}">${esc(fmtMm(f.gap_mm))}</td>
                    <td class="num mono muted">${esc(fmtMm(f.target_min_gap_mm))}</td>
                    <td class="num mono ${toNum(f.interference_mm3, 0) > 0 ? "text-danger" : "muted"}">${esc(fmtMm3(f.interference_mm3))}</td>
                    <td>${badge(passed ? "PASS" : "CLASH", passed ? "pass" : "danger")}</td>
                  </tr>
                `;
              }).join("")}
            </tbody>
          </table>
        </div>
      `;
    }

    if (activeDetailTab === "bom") {
      const bomObj = lastQuote.bom || lastQuote.manufacturing?.bom || {};
      const lines = Array.isArray(bomObj) ? bomObj : (bomObj.lines || []);
      if (!lines.length) {
        return emptyState("No exploded Super-BOM lines", "Fix any constraint error to explode the variant BOM.");
      }
      return `
        <div class="table-wrap">
          <table class="data-table">
            <thead>
              <tr>
                <th>Item</th>
                <th>Part ID</th>
                <th>Description</th>
                <th>Category</th>
                <th class="num">Qty</th>
                <th class="num">Unit Cost</th>
                <th class="num">Extended</th>
                <th class="num">Lead</th>
                <th>3D Solid</th>
              </tr>
            </thead>
            <tbody>
              ${lines.map((l) => `
                <tr ${l.solid_name ? `class="clickable" data-select-solid="${esc(l.solid_name)}" title="Select solid in 3D viewer"` : ""}>
                  <td class="mono muted">${esc(l.item_no ?? "")}</td>
                  <td class="mono">${partLink(l.part_id)}</td>
                  <td>${esc(l.description || "")}</td>
                  <td>${badge(l.category || "Part", "neutral")}</td>
                  <td class="num mono">${esc(fmtQty(l.qty))}</td>
                  <td class="num mono">${esc(fmtMoney(l.unit_cost))}</td>
                  <td class="num mono"><strong>${esc(fmtMoney(l.extended_cost))}</strong></td>
                  <td class="num mono muted">${l.lead_time_days != null ? `${l.lead_time_days}d` : "—"}</td>
                  <td class="mono text-accent">${esc(l.solid_name || "—")}</td>
                </tr>
              `).join("")}
            </tbody>
          </table>
        </div>
      `;
    }

    // Routing tab
    const routing = lastQuote.routing || lastQuote.manufacturing?.routing || {};
    const ops = Array.isArray(routing) ? routing : (routing.operations || []);
    if (!ops.length) {
      return emptyState("No Super-Routing operations", "Fix any constraint error to explode the shop routing.");
    }
    return `
      <div class="table-wrap">
        <table class="data-table">
          <thead>
            <tr>
              <th>Seq</th>
              <th>Work Center</th>
              <th>Operation Description</th>
              <th class="num">Setup (min)</th>
              <th class="num">Run / Unit (min)</th>
              <th class="num">Queue (min)</th>
            </tr>
          </thead>
          <tbody>
            ${ops.map((op) => `
              <tr>
                <td class="mono">${esc(op.seq)}</td>
                <td class="mono"><strong>${esc(op.work_center_id)}</strong></td>
                <td>${esc(op.description)}</td>
                <td class="num mono">${esc(fmtNum(op.setup_minutes, 1))}</td>
                <td class="num mono">${esc(fmtNum(op.run_minutes_per_unit ?? op.run_minutes, 1))}</td>
                <td class="num mono muted">${esc(fmtNum(op.queue_minutes, 1))}</td>
              </tr>
            `).join("")}
          </tbody>
        </table>
      </div>
    `;
  };

  let lastMeshUrl = "";

  const syncControls = () => {
    const fam = currentFamily();
    const famCode = familyKey(fam);
    const controlsHost = stage.querySelector("#cpq-controls");
    if (controlsHost) {
      controlsHost.innerHTML = (fam.characteristics || [])
        .map((def) => renderCharacteristicControl(def, selections[def.name]))
        .join("");
    }
    const famTitle = stage.querySelector("#cpq-fam-title");
    const famSub = stage.querySelector("#cpq-fam-sub");
    const famRev = stage.querySelector("#cpq-fam-rev");
    if (famTitle) famTitle.textContent = fam.name || famCode;
    if (famSub) famSub.textContent = fam.description || `${famCode} · Plant ${fam.plant || "—"}`;
    if (famRev) famRev.innerHTML = badge(`Rev ${fam.revision || "A"}`, "neutral");

    const presetsHost = stage.querySelector("#cpq-presets");
    if (presetsHost) {
      const presets = QUICK_PRESETS[famCode] || [];
      presetsHost.innerHTML =
        `<span class="control-label">Quick Presets</span>` +
        presets
          .map(
            (p) => `
          <button type="button" class="btn btn-sm ${p.tone === "danger" ? "btn-danger" : "btn-subtle"}" data-preset="${esc(p.id)}">
            ${esc(p.label)}
          </button>`,
          )
          .join("");
    }

    stage.querySelectorAll("[data-family]").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.family === activeFamilyCode);
    });

    wireControlInputs();
  };

  const syncResultPanels = () => {
    const verdictHost = stage.querySelector("#cpq-verdict-host");
    if (verdictHost) verdictHost.innerHTML = renderVerdict();

    const pricingHost = stage.querySelector("#cpq-pricing-host");
    if (pricingHost) pricingHost.innerHTML = renderCommercialSummary();

    const runBtn = stage.querySelector("#cpq-run-btn");
    if (runBtn) {
      runBtn.disabled = isConfiguring;
      runBtn.textContent = isConfiguring ? "Evaluating 3D Fit…" : "Configure & Verify 3D Fit";
    }

    const fitCount = lastQuote?.fit_results?.length ?? 0;
    const bomCount = (lastQuote?.bom?.lines || lastQuote?.manufacturing?.bom?.lines || []).length;
    const rtgCount = (lastQuote?.routing?.operations || lastQuote?.manufacturing?.routing?.operations || []).length;
    const tabFit = stage.querySelector('[data-cpq-tab="fit"]');
    const tabBom = stage.querySelector('[data-cpq-tab="bom"]');
    const tabRtg = stage.querySelector('[data-cpq-tab="routing"]');
    if (tabFit) {
      tabFit.textContent = `3D Clearance Proofs (${fitCount})`;
      tabFit.classList.toggle("active", activeDetailTab === "fit");
    }
    if (tabBom) {
      tabBom.textContent = `Exploded Super-BOM (${bomCount})`;
      tabBom.classList.toggle("active", activeDetailTab === "bom");
    }
    if (tabRtg) {
      tabRtg.textContent = `Exploded Super-Routing (${rtgCount})`;
      tabRtg.classList.toggle("active", activeDetailTab === "routing");
    }

    const detailHost = stage.querySelector("#cpq-detail-host");
    if (detailHost) {
      detailHost.innerHTML = renderDetailsTabContent();
      wireDetailInteractions();
    }

    const meshUrl = resolveMeshUrl(lastQuote?.mesh_url);
    const viewer = stage.querySelector("#cpq-viewer");
    const facts = stage.querySelector("#cpq-viewer-facts");
    if (!isConfiguring && viewer && meshUrl && meshUrl !== lastMeshUrl) {
      lastMeshUrl = meshUrl;
      if (facts) {
        facts.classList.remove("text-danger");
        facts.textContent = `Loading ${meshUrl}…`;
      }
      viewer.clear?.();
      viewer.setAttribute("src", meshUrl);
    }
  };

  const wireDetailInteractions = () => {
    const viewer = stage.querySelector("#cpq-viewer");
    stage.querySelectorAll("[data-fit-idx]").forEach((row) => {
      row.addEventListener("click", () => {
        const fit = lastQuote?.fit_results?.[Number(row.dataset.fitIdx)];
        if (!fit || !viewer) return;
        const solids = [
          ...(Array.isArray(fit.side_a) ? fit.side_a : [fit.side_a]),
          ...(Array.isArray(fit.side_b) ? fit.side_b : [fit.side_b]),
        ].filter(Boolean);
        if (solids.length) {
          viewer.clear?.();
          viewer.only?.(solids);
          viewer.highlight?.(solids);
          viewer.frame?.(solids);
          ctx.toast(`Isolated ${solids.join(" ↔ ")} in 3D viewer`);
        }
      });
    });

    stage.querySelectorAll("[data-select-solid]").forEach((row) => {
      row.addEventListener("click", (ev) => {
        if (ev.target?.closest?.("[data-part-360]")) return;
        const solid = row.dataset.selectSolid;
        if (solid && viewer) {
          viewer.clear?.();
          viewer.select?.(solid);
          viewer.frame?.([solid]);
        }
      });
    });
  };

  const wireControlInputs = () => {
    stage.querySelectorAll("[data-preset]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const presets = QUICK_PRESETS[activeFamilyCode] || [];
        const p = presets.find((item) => item.id === btn.dataset.preset);
        if (!p) return;
        selections = { ...selections, ...p.selections };
        syncControls();
        runConfigure();
      });
    });

    stage.querySelectorAll("[data-char-name]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const name = btn.dataset.charName;
        const type = btn.dataset.charType;
        const raw = btn.dataset.charVal;
        selections[name] = type === "int" ? Number(raw) : raw;
        syncControls();
        runConfigure();
      });
    });

    stage.querySelectorAll("[data-char-input]").forEach((inp) => {
      const name = inp.dataset.charInput;
      const type = inp.dataset.charType;
      const readVal = () => {
        if (type === "bool") return Boolean(inp.checked);
        if (type === "int") return parseInt(inp.value, 10);
        if (type === "decimal") return Number(inp.value);
        return inp.value;
      };
      if (inp.type === "range") {
        inp.addEventListener("input", () => {
          const v = readVal();
          selections[name] = v;
          const sync = stage.querySelector(`[data-char-sync="${name}"]`);
          if (sync) sync.value = v;
          const hint = stage.querySelector(`#cpq-val-${name}`);
          if (hint) {
            const def = (currentFamily().characteristics || []).find((c) => c.name === name);
            hint.textContent = `${v}${def?.unit ? ` ${def.unit}` : ""}`;
          }
        });
        inp.addEventListener("change", () => runConfigure());
      } else {
        inp.addEventListener("change", () => {
          selections[name] = readVal();
          runConfigure();
        });
      }
    });

    stage.querySelectorAll("[data-char-sync]").forEach((inp) => {
      inp.addEventListener("change", () => {
        const name = inp.dataset.charSync;
        const v = parseInt(inp.value, 10);
        if (Number.isFinite(v)) {
          selections[name] = v;
          const rng = stage.querySelector(`[data-char-input="${name}"]`);
          if (rng) rng.value = v;
          runConfigure();
        }
      });
    });
  };

  const mountShellOnce = () => {
    const fam = currentFamily();
    const famCode = familyKey(fam);

    stage.innerHTML = `
      <div class="view-header">
        <div>
          <h1 class="view-title">3D Variant CPQ Configurator</h1>
          <p class="view-subtitle">
            Declarative constraint solver + live parametric 3D solid builder + real <code>bomcad-fit</code> collision blocking
          </p>
        </div>
        <div class="view-actions">
          <div class="segmented" role="tablist" aria-label="Product family">
            ${families.map((f) => {
              const code = familyKey(f);
              return `<button type="button" class="${code === activeFamilyCode ? "active" : ""}" data-family="${esc(code)}">${esc(f.name || code)} (${esc(code)})</button>`;
            }).join("")}
          </div>
        </div>
      </div>

      <div class="card">
        <div class="card-body row-between">
          <div class="row" id="cpq-presets"></div>
          <div class="row">
            <button type="button" class="btn btn-subtle btn-sm" id="cpq-reset-view">Reset 3D Camera</button>
            <button type="button" class="btn btn-primary btn-sm" id="cpq-run-btn">Configure &amp; Verify 3D Fit</button>
          </div>
        </div>
      </div>

      <div id="cpq-verdict-host"></div>

      <div class="grid-split-3d">
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title" id="cpq-fam-title">${esc(fam.name || famCode)}</h2>
              <div class="card-subtitle" id="cpq-fam-sub">${esc(fam.description || "")}</div>
            </div>
            <div id="cpq-fam-rev">${badge(`Rev ${fam.revision || "A"}`, "neutral")}</div>
          </div>
          <div class="card-body stack" id="cpq-controls" style="gap: 12px;"></div>
        </div>

        <div class="stack">
          ${viewerHostHtml({
            id: "cpq-viewer",
            src: "",
            mode: "select",
            height: 430,
            theme: ctx.theme,
            subtitle: "Drag to orbit · Scroll to zoom · Click any clearance row below to isolate colliding solids",
          })}
          <div id="cpq-pricing-host"></div>
        </div>
      </div>

      <div class="card">
        <div class="card-header" style="padding-bottom: 0; border-bottom: 0;">
          <div class="tab-bar" style="width: 100%;">
            <button type="button" class="tab-btn active" data-cpq-tab="fit">3D Clearance Proofs (0)</button>
            <button type="button" class="tab-btn" data-cpq-tab="bom">Exploded Super-BOM (0)</button>
            <button type="button" class="tab-btn" data-cpq-tab="routing">Exploded Super-Routing (0)</button>
          </div>
        </div>
        <div class="card-body-flush" id="cpq-detail-host"></div>
      </div>
    `;

    const viewer = stage.querySelector("#cpq-viewer");
    const facts = stage.querySelector("#cpq-viewer-facts");
    bindViewerTelemetry(viewer, facts);

    stage.querySelectorAll("[data-family]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const nextCode = btn.dataset.family;
        if (nextCode === activeFamilyCode) return;
        activeFamilyCode = nextCode;
        selections = initSelectionsForFamily(currentFamily());
        lastQuote = null;
        lastError = null;
        syncControls();
        runConfigure();
      });
    });

    stage.querySelector("#cpq-run-btn")?.addEventListener("click", () => runConfigure());
    stage.querySelector("#cpq-reset-view")?.addEventListener("click", () => {
      viewer?.clear?.();
      viewer?.frame?.();
    });

    stage.querySelectorAll("[data-cpq-tab]").forEach((btn) => {
      btn.addEventListener("click", () => {
        activeDetailTab = btn.dataset.cpqTab;
        syncResultPanels();
      });
    });

    syncControls();
    syncResultPanels();
  };

  async function runConfigure() {
    const seq = ++configureSeq;
    const familyId = activeFamilyCode;
    const snapshotSelections = { ...selections };
    isConfiguring = true;
    lastError = null;
    syncResultPanels();

    try {
      const result = await ctx.api.configuratorConfigure({
        family_id: familyId,
        selections: snapshotSelections,
      });
      if (isStale() || seq !== configureSeq) return;
      lastQuote = result;
      isConfiguring = false;
      syncResultPanels();
    } catch (err) {
      if (isStale() || seq !== configureSeq) return;
      lastError = err;
      isConfiguring = false;
      syncResultPanels();
    }
  }

  mountShellOnce();
  await runConfigure();
}
