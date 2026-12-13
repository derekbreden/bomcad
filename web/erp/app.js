// BOMCAD Browser ERP Workbench — Main Controller & Router
// Zero-build ES module SPA backed 100% by live `bomcad serve` endpoints.

import { BomcadApiClient, ROLES, connectEventStream } from "./lib/api.js";
import {
  esc,
  fmtDate,
  fmtEnum,
  fmtMoney,
  fmtPct,
  fmtQty,
  fmtRelativeTime,
  highlightArtifact,
  stockBucketKind,
  stockBucketLabel,
  toNum,
} from "./lib/format.js";
import { booksLocation, destination, workArea, projectLocation, projectHash } from "./lib/navigation.js";
import { createCommandPalette } from "./lib/palette.js";
import {
  badge,
  bindViewerTelemetry,
  errorBanner,
  loadingState,
  partLink,
  statusTone,
  syncAllViewerThemes,
  tcodeBadge,
  viewerHostHtml,
} from "./lib/ui.js";

import { renderOverview } from "./views/overview.js";
import { renderConfigurator } from "./views/configurator.js";
import { renderMrp } from "./views/mrp.js";
import { renderLedger } from "./views/ledger.js";
import { renderFinance } from "./views/finance.js";
import { renderEtoEcm } from "./views/eto_ecm.js";
import { renderSapAtp } from "./views/sap_atp.js";
import { renderCompliance } from "./views/compliance.js";
import { renderField } from "./views/field.js";
import { renderMes } from "./views/mes.js";
import { renderWmsPm } from "./views/wms_pm.js";
import { renderCopilots } from "./views/copilots.js";
import { renderBooks } from "./views/books.js";

const ROUTES = {
  engineering: {
    title: "Engineering",
    async render(...args) {
      const { renderEngineering } = await import("./views/engineering.js");
      return renderEngineering(...args);
    },
  },
  overview: { title: "Overview", render: renderOverview },
  configurator: { title: "Configurator", render: renderConfigurator },
  mrp: { title: "Planning", render: renderMrp },
  ledger: { title: "Inventory", render: renderLedger },
  finance: { title: "Journal", render: renderFinance },
  "eto-ecm": { title: "Engineering changes", render: renderEtoEcm },
  "sap-atp": { title: "Sales & availability", render: renderSapAtp },
  compliance: { title: "Compliance", render: renderCompliance },
  field: { title: "Field service", render: renderField },
  mes: { title: "Shop floor", render: renderMes },
  "wms-pm": { title: "Warehouse", render: renderWmsPm },
  copilots: { title: "Approvals", render: renderCopilots },
  books: { title: "Books", render: renderBooks },
};

const PERSONAS = {
  engineer: {
    id: "engineer",
    label: "Engineer",
    role: "engineer",
    entity: "",
    home: "configurator",
  },
  buyer: {
    id: "buyer",
    label: "Buyer",
    role: "buyer",
    entity: "",
    home: "ledger",
  },
  planner: {
    id: "planner",
    label: "Planner",
    role: "planner",
    entity: "",
    home: "mrp",
  },
  shop_floor: {
    id: "shop_floor",
    label: "Shop Floor",
    role: "shop_floor",
    entity: "",
    home: "mes",
  },
  cfo: {
    id: "cfo",
    label: "CFO",
    role: "accountant",
    entity: "",
    home: "finance",
  },
  mx_sales: {
    id: "mx_sales",
    label: "MX Sales",
    role: "sales",
    entity: "MX01",
    home: "sap-atp",
  },
};

const colorSchemeMedia =
  typeof window !== "undefined" && typeof window.matchMedia === "function"
    ? window.matchMedia("(prefers-color-scheme: dark)")
    : null;

function loadInitialDensity() {
  try {
    return localStorage.getItem("bomcad.erp.density") === "dense" ? "dense" : "comfortable";
  } catch {
    return "comfortable";
  }
}

function loadInitialThemeMode() {
  try {
    const saved = localStorage.getItem("bomcad.erp.themeMode");
    if (saved === "light" || saved === "dark" || saved === "system") return saved;
    const legacy = localStorage.getItem("bomcad.erp.theme");
    if (legacy === "light" || legacy === "dark") return legacy;
  } catch {
    // Fallback to system preference.
  }
  return "system";
}

function resolveTheme(mode) {
  if (mode === "dark") return "dark";
  if (mode === "light") return "light";
  return colorSchemeMedia?.matches ? "dark" : "light";
}

function loadInitialSidebarCollapsed() {
  try {
    return localStorage.getItem("bomcad.erp.sidebarCollapsed") === "1";
  } catch {
    return false;
  }
}

function isTypingTarget(target) {
  if (!target || typeof target !== "object") return false;
  const tag = String(target.tagName || "").toUpperCase();
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return true;
  if (target.isContentEditable) return true;
  return Boolean(typeof target.closest === "function" && target.closest("[contenteditable='true']"));
}

const paired = window.bomcadPaired;
// Sandboxed remote frames cannot put a private company's navigation on the pairing page.
const currentLocation = paired ? {
  get hash() { return paired.hash; },
  set hash(value) {
    if (paired.hash === value) return;
    paired.hash = value;
    void renderActiveRoute();
  },
} : location;
function rememberView(hash, push) {
  if (paired) paired.hash = hash;
  else history[push ? "pushState" : "replaceState"](null, "", hash);
}

const initialThemeMode = paired?.theme || loadInitialThemeMode();
function preference(key) {
  try { return localStorage.getItem(key); } catch { return null; }
}
function remember(key, value) {
  try { localStorage.setItem(key, value); } catch { /* Storage is optional on paired devices. */ }
}

const state = {
  route: parseRoute(),
  booksContext: null,
  role: paired?.scope.operations || paired?.scope.books || preference("bomcad.erp.role") || "admin",
  entity: preference("bomcad.erp.entity") || "",
  density: loadInitialDensity(),
  themeMode: initialThemeMode,
  theme: resolveTheme(initialThemeMode),
  sidebarCollapsed: loadInitialSidebarCollapsed(),
  health: null,
  companies: [],
  liveEvents: [],
  drawerRawText: "",
  activeCleanup: null,
  renderTicket: 0,
  palette: null,
};

function resolveActivePersonaId(role, entity) {
  if (role === "sales" && entity === "MX01") return "mx_sales";
  for (const p of Object.values(PERSONAS)) {
    if (p.id === "mx_sales") continue;
    if (p.role === role) return p.id;
  }
  return "";
}

function syncPersonaUi(explicitId = null) {
  const activeId = explicitId !== null ? explicitId : resolveActivePersonaId(state.role, state.entity);
  const persona = activeId ? PERSONAS[activeId] : null;
  syncRoleLabel();

  document.querySelectorAll(".persona-btn[data-persona]").forEach((btn) => {
    const isActive = btn.dataset.persona === activeId;
    btn.classList.toggle("active", isActive);
    btn.setAttribute("aria-pressed", isActive ? "true" : "false");
  });


  const tag = document.getElementById("persona-active-tag");
  if (tag) {
    const roleLabel = ROLES.find((r) => r.id === state.role)?.label || state.role;
    tag.textContent = persona ? persona.label : roleLabel;
  }
}

function activatePersona(personaId) {
  const persona = PERSONAS[personaId];
  if (!persona || paired) return;

  state.role = persona.role;
  state.entity = persona.entity;
  remember("bomcad.erp.role", state.role);
  remember("bomcad.erp.entity", state.entity);

  const roleSel = document.getElementById("role-select");
  if (roleSel) roleSel.value = state.role;

  const entitySel = document.getElementById("entity-select");
  if (entitySel) {
    if (persona.entity && !Array.from(entitySel.options).some((opt) => opt.value === persona.entity)) {
      const opt = document.createElement("option");
      opt.value = persona.entity;
      opt.textContent = persona.entity;
      opt.title = persona.entity;
      entitySel.appendChild(opt);
    }
    entitySel.value = persona.entity;
    syncEntitySelectTitle(entitySel);
  }

  const actorBadge = document.getElementById("actor-badge");
  if (actorBadge) actorBadge.textContent = getActorForRole(state.role);

  closeMenus();
  syncPersonaUi(persona.id);
  showToast(
    `Persona: ${persona.label} · Role: ${state.role}${state.entity ? ` · Entity: ${state.entity}` : " · All Entities"}`,
    "pass",
    { key: "role", durationMs: 2200 },
  );

  if (parseRoute() === persona.home) {
    renderActiveRoute();
  } else {
    currentLocation.hash = `#${persona.home}`;
  }
}

function setEntityScope(entityCode) {
  if (workArea(state.route) !== "operations") return;
  const code = String(entityCode || "");
  state.entity = code;
  remember("bomcad.erp.entity", state.entity);
  const entitySel = document.getElementById("entity-select");
  if (entitySel) {
    if (code && !Array.from(entitySel.options).some((opt) => opt.value === code)) {
      const opt = document.createElement("option");
      opt.value = code;
      opt.textContent = code;
      opt.title = code;
      entitySel.appendChild(opt);
    }
    entitySel.value = code;
    syncEntitySelectTitle(entitySel);
  }
  syncPersonaUi();
  showToast(
    code ? `Event history · ${code}` : "Event history · All companies",
    "pass",
    { key: "entity", durationMs: 1800 },
  );
  if (state.route === "overview") entitySel?.dispatchEvent(new Event("change", { bubbles: true }));
  else currentLocation.hash = "#overview";
}

function getActorForRole(roleId) {
  return ROLES.find((r) => r.id === roleId)?.actor || `workbench-${roleId}`;
}

const api = new BomcadApiClient({
  getRole: () => state.role,
  getActor: () => getActorForRole(state.role),
});

// Ensure `<bomcad-viewer>` is registered even when served from a non-standard mount.
async function ensureViewerComponent() {
  if (customElements.get("bomcad-viewer")) return;
  for (const path of ["/viewer/bomcad-viewer.js", "../viewer/bomcad-viewer.js"]) {
    try {
      await import(path);
      if (customElements.get("bomcad-viewer")) return;
    } catch {
      // Continue fallback.
    }
  }
}

// --- Toast & Drawer Helpers ---
function showToast(message, tone = "neutral", { key = "", durationMs = 3600 } = {}) {
  const region = document.getElementById("toast-region");
  if (!region) return;
  if (key) {
    for (const prev of region.querySelectorAll("[data-toast-key]")) {
      if (prev.dataset.toastKey === key) prev.remove();
    }
  }
  const el = document.createElement("div");
  el.className = `toast ${tone === "danger" ? "toast-danger" : tone === "pass" ? "toast-pass" : ""}`;
  if (key) el.dataset.toastKey = key;
  el.textContent = message;
  region.appendChild(el);
  setTimeout(() => el.remove(), durationMs);
}

let drawerCleanup = null;

function openDrawer({ title, subtitle = "", html = "", rawText = "", onClose = null } = {}) {
  const drawer = document.getElementById("inspector-drawer");
  const backdrop = document.getElementById("drawer-backdrop");
  const titleEl = document.getElementById("drawer-title");
  const subEl = document.getElementById("drawer-subtitle");
  const bodyEl = document.getElementById("drawer-body");
  const copyBtn = document.getElementById("drawer-copy");
  if (!drawer || !backdrop || !bodyEl) return null;
  if (typeof drawerCleanup === "function") {
    try { drawerCleanup(); } catch { /* noop */ }
    drawerCleanup = null;
  }
  titleEl.textContent = title || "Inspector";
  subEl.textContent = subtitle || "";
  bodyEl.innerHTML = html;
  state.drawerRawText = rawText || "";
  if (copyBtn) copyBtn.hidden = !state.drawerRawText;
  drawerCleanup = typeof onClose === "function" ? onClose : null;
  drawer.hidden = false;
  backdrop.hidden = false;
  return bodyEl;
}

function closeDrawer() {
  if (typeof drawerCleanup === "function") {
    try { drawerCleanup(); } catch { /* noop */ }
    drawerCleanup = null;
  }
  const drawer = document.getElementById("inspector-drawer");
  const backdrop = document.getElementById("drawer-backdrop");
  if (drawer) drawer.hidden = true;
  if (backdrop) backdrop.hidden = true;
}

function openCodeDrawer({ title, subtitle = "", content, contentType = "application/json" }) {
  const highlighted = highlightArtifact(content, contentType);
  openDrawer({
    title,
    subtitle,
    rawText: content,
    html: `<pre class="code-block">${highlighted}</pre>`,
  });
}

// --- Density Engine (`comfortable` | `dense`) ---
function applyDensity(mode, { announce = false } = {}) {
  const next = mode === "dense" ? "dense" : "comfortable";
  state.density = next;
  document.documentElement.setAttribute("data-density", next);
  try {
    remember("bomcad.erp.density", next);
  } catch {
    // Ignore storage restriction.
  }

  document.querySelectorAll("#density-toggle [data-density-mode]").forEach((btn) => {
    const active = btn.dataset.densityMode === next;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-checked", active ? "true" : "false");
  });

  if (announce) {
    showToast(
      next === "dense"
        ? "Density: Dense (Power Mode · 27px rows & compact KPI ribbon)"
        : "Density: Comfortable (Calm Reading · 45px rows)",
      "pass",
      { key: "density", durationMs: 1900 },
    );
  }

  window.dispatchEvent(new CustomEvent("bomcad:density-change", { detail: { density: next } }));
}

// --- 3-Way Theme Engine (`light` | `dark` | `system`) ---
function applyThemeMode(mode, { announce = false } = {}) {
  const nextMode = mode === "light" || mode === "dark" || mode === "system" ? mode : "system";
  state.themeMode = nextMode;
  state.theme = resolveTheme(nextMode);

  document.documentElement.setAttribute("data-theme", state.theme);
  document.documentElement.setAttribute("data-theme-mode", state.themeMode);
  try {
    remember("bomcad.erp.themeMode", state.themeMode);
    remember("bomcad.erp.theme", state.theme);
  } catch {
    // Ignore storage restriction.
  }

  document.querySelectorAll("#theme-toggle [data-theme-mode]").forEach((btn) => {
    const active = btn.dataset.themeMode === nextMode;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-checked", active ? "true" : "false");
  });

  syncAllViewerThemes(state.theme);

  if (announce) {
    const label =
      nextMode === "system"
        ? `Theme: System (${state.theme === "dark" ? "Dark" : "Light"} active)`
        : `Theme: ${nextMode === "dark" ? "Dark" : "Light"}`;
    showToast(label, "pass", { key: "theme", durationMs: 1800 });
  }

  window.dispatchEvent(
    new CustomEvent("bomcad:theme-change", {
      detail: { theme: state.theme, themeMode: state.themeMode },
    }),
  );
}

// --- Collapsible Sidebar Rail (`[`) ---
function applySidebarCollapsed(collapsed) {
  state.sidebarCollapsed = Boolean(collapsed);
  document.body.classList.toggle("sidebar-collapsed", state.sidebarCollapsed);
  try {
    remember("bomcad.erp.sidebarCollapsed", state.sidebarCollapsed ? "1" : "0");
  } catch {
    // Ignore storage restriction.
  }

  syncSidebar();
}

// --- Live Material Master 360° Inspector (`MM03 · CS03 · CS15 · CK11N · MD04` + 3D) ---
async function fetchLivePartsCatalog() {
  try {
    const res = await api.parts({});
    const list = Array.isArray(res) ? res : (res?.parts || res?.items || []);
    if (Array.isArray(list)) return list;
  } catch {
    // Fallback if unauthorized or offline.
  }
  return [];
}

function formatPart360Md04Kind(kind) {
  if (!kind) return "—";
  if (typeof kind === "string") return fmtEnum(kind);
  const keys = Object.keys(kind);
  if (keys.length === 1) {
    const k = keys[0];
    const inner = kind[k];
    if (inner !== null && inner !== undefined) {
      return `${fmtEnum(k)} · ${fmtEnum(inner)}`;
    }
    return fmtEnum(k);
  }
  return fmtEnum(kind);
}

function renderPart360SectionHtml(detail, section) {
  const part = detail?.part || {};
  const cost = detail?.cost_rollup || {};
  const stockPositions = Array.isArray(detail?.stock_positions) ? detail.stock_positions : [];
  const bomComponents = Array.isArray(detail?.bom_components) ? detail.bom_components : [];
  const whereUsed = Array.isArray(detail?.where_used) ? detail.where_used : [];
  const openPos = Array.isArray(detail?.open_purchase_orders) ? detail.open_purchase_orders : [];
  const openWos = Array.isArray(detail?.open_work_orders) ? detail.open_work_orders : [];
  const openSos = Array.isArray(detail?.open_sales_orders) ? detail.open_sales_orders : [];
  const md04 = detail?.md04 || {};
  const md04List = md04.list || null;
  const md04Rows = Array.isArray(md04List?.rows) ? md04List.rows : [];
  const plannedOrders = Array.isArray(md04.planned_orders) ? md04.planned_orders : [];
  const md04Exceptions = Array.isArray(md04.exceptions) ? md04.exceptions : [];
  const sapAnomalies = Array.isArray(detail?.sap_anomalies) ? detail.sap_anomalies : [];
  const ccy = cost.currency || stockPositions[0]?.currency || "USD";
  const showAll = section === "all";

  const parts = [];

  // 1. CK11N Cost Rollup
  if (showAll || section === "cost") {
    parts.push(`
      <div class="card">
        <div class="card-header">
          <div class="row" style="gap: 6px;">
            ${tcodeBadge("CK11N", "Standard Cost Estimate Rollup")}
            <h4 class="card-title">Cost Rollup</h4>
          </div>
          <div class="row" style="gap: 6px;">
            ${badge(cost.method || "CK11N", "accent")}
            ${cost.as_of ? `<span class="mono muted" style="font-size: 11px;">As of ${esc(fmtDate(cost.as_of))}</span>` : ""}
          </div>
        </div>
        <div class="card-body">
          <div class="part360-cost-grid">
            <div class="part360-cost-tile">
              <span class="part360-cost-lbl">Material Cost</span>
              <span class="part360-cost-val mono">${esc(fmtMoney(cost.material_cost ?? 0, ccy))}</span>
            </div>
            <div class="part360-cost-tile">
              <span class="part360-cost-lbl">Conversion Cost</span>
              <span class="part360-cost-val mono">${esc(fmtMoney(cost.conversion_cost ?? 0, ccy))}</span>
              <span class="muted mono" style="font-size: 10.5px;">
                Labor ${esc(fmtMoney(cost.direct_labor_cost ?? 0, ccy))} · OH ${esc(fmtMoney(cost.machine_overhead_cost ?? 0, ccy))}
              </span>
            </div>
            <div class="part360-cost-tile part360-cost-total">
              <span class="part360-cost-lbl">Total Unit Cost</span>
              <span class="part360-cost-val mono">${esc(fmtMoney(cost.total_unit_cost ?? part.standard_unit_cost ?? 0, ccy))}</span>
              <span class="muted mono" style="font-size: 10.5px;">
                ${part.moving_avg_unit_cost ? `Moving Avg ${esc(fmtMoney(part.moving_avg_unit_cost, ccy))}` : "Material + Conversion"}
              </span>
            </div>
          </div>
        </div>
      </div>
    `);
  }

  // 2. MATDOC Stock Positions + Open FIFO Cost Layers
  if (showAll || section === "stock") {
    const allLayers = [];
    for (const pos of stockPositions) {
      for (const l of pos.layers || []) {
        allLayers.push({
          company: pos.company,
          plant: pos.plant,
          sloc: pos.storage_location,
          currency: pos.currency || ccy,
          ...l,
        });
      }
    }
    parts.push(`
      <div class="card">
        <div class="card-header">
          <div class="row" style="gap: 6px;">
            ${tcodeBadge("MATDOC", "Material Document Stock Positions")}
            <h4 class="card-title">Stock Positions (${stockPositions.length})</h4>
          </div>
          ${badge(`${allLayers.length} FIFO layer${allLayers.length === 1 ? "" : "s"}`, allLayers.length ? "info" : "neutral")}
        </div>
        <div class="card-body-flush">
          ${stockPositions.length ? `
            <div class="table-wrap">
              <table class="data-table">
                <thead>
                  <tr>
                    <th>Co / Plant</th>
                    <th>SLoc / Bucket</th>
                    <th class="num">On-Hand</th>
                    <th class="num">Avail</th>
                    <th class="num">Value</th>
                  </tr>
                </thead>
                <tbody>
                  ${stockPositions.map((pos) => `
                    <tr>
                      <td class="mono">${esc(pos.company || "—")} / ${esc(pos.plant || "—")}</td>
                      <td>
                        <span class="mono">${esc(pos.storage_location || "—")}</span>
                        ${badge(stockBucketLabel(pos.bucket), statusTone(stockBucketKind(pos.bucket)))}
                        ${pos.lot_id ? `<div class="muted mono" style="font-size: 10.5px;">Lot ${esc(pos.lot_id)}</div>` : ""}
                      </td>
                      <td class="num mono">${esc(fmtQty(pos.on_hand, pos.base_unit || part.unit || ""))}</td>
                      <td class="num mono">${esc(fmtQty(pos.available ?? pos.on_hand))}</td>
                      <td class="num mono"><strong>${esc(fmtMoney(pos.total_value, pos.currency || ccy))}</strong></td>
                    </tr>
                  `).join("")}
                </tbody>
              </table>
            </div>
            ${allLayers.length ? `
              <details class="part360-subdetails" ${section === "stock" ? "open" : ""}>
                <summary>Open FIFO Valuation Layers (${allLayers.length})</summary>
                <div class="table-wrap">
                  <table class="data-table">
                    <thead>
                      <tr>
                        <th>Plant / SLoc</th>
                        <th>Received</th>
                        <th class="num">Rem Qty</th>
                        <th class="num">Unit Cost</th>
                        <th class="num">Rem Value</th>
                      </tr>
                    </thead>
                    <tbody>
                      ${allLayers.slice(0, 20).map((l) => `
                        <tr>
                          <td class="mono">${esc(l.plant)} / ${esc(l.sloc)}</td>
                          <td class="mono muted">${esc(fmtDate(l.received_at || l.posting_date))}</td>
                          <td class="num mono">${esc(fmtQty(l.remaining_qty))}</td>
                          <td class="num mono">${esc(fmtMoney(l.unit_cost, l.currency))}</td>
                          <td class="num mono"><strong>${esc(fmtMoney(l.remaining_value, l.currency))}</strong></td>
                        </tr>
                      `).join("")}
                    </tbody>
                  </table>
                </div>
              </details>
            ` : ""}
          ` : `<div class="card-body muted">No active MATDOC stock positions in authorized scope.</div>`}
        </div>
      </div>
    `);
  }

  // 3. CS03 BOM Components & CS15 Where-Used Parent Assemblies
  if (showAll || section === "bom") {
    parts.push(`
      <div class="card">
        <div class="card-header">
          <div class="row" style="gap: 6px;">
            ${tcodeBadge("CS03", "Display Material BOM")}
            <h4 class="card-title">BOM Components (${bomComponents.length})</h4>
          </div>
          <span class="muted" style="font-size: 11px;">Click any SKU to drill into its 360°</span>
        </div>
        <div class="card-body-flush">
          ${bomComponents.length ? `
            <div class="table-wrap">
              <table class="data-table">
                <thead>
                  <tr>
                    <th>Component SKU</th>
                    <th>Description</th>
                    <th class="num">Qty / Per</th>
                    <th class="num">Ext Cost</th>
                  </tr>
                </thead>
                <tbody>
                  ${bomComponents.map((c) => `
                    <tr>
                      <td class="mono">${partLink(c.part_id)}</td>
                      <td>${esc(c.description || "—")}</td>
                      <td class="num mono">${esc(fmtQty(c.effective_qty_per ?? c.qty_per, c.unit || ""))}${toNum(c.scrap_rate, 0) > 0 ? `<div class="muted" style="font-size: 10px;">+${esc(fmtPct(toNum(c.scrap_rate, 0) * 100, 1))} scrap</div>` : ""}</td>
                      <td class="num mono"><strong>${esc(fmtMoney(c.extended_cost, ccy))}</strong></td>
                    </tr>
                  `).join("")}
                </tbody>
              </table>
            </div>
          ` : `<div class="card-body muted">Purchased / leaf component — zero direct BOM subcomponents.</div>`}
        </div>
      </div>

      <div class="card">
        <div class="card-header">
          <div class="row" style="gap: 6px;">
            ${tcodeBadge("CS15", "Multi-Level Where-Used List")}
            <h4 class="card-title">Where-Used Parent Assemblies (${whereUsed.length})</h4>
          </div>
          <span class="muted" style="font-size: 11px;">Click parent SKU to inspect</span>
        </div>
        <div class="card-body-flush">
          ${whereUsed.length ? `
            <div class="table-wrap">
              <table class="data-table">
                <thead>
                  <tr>
                    <th>Lvl</th>
                    <th>Parent Assembly</th>
                    <th>Description</th>
                    <th class="num">Cum Qty</th>
                  </tr>
                </thead>
                <tbody>
                  ${whereUsed.map((w) => `
                    <tr>
                      <td class="mono">${badge(`L${w.depth ?? 1}`, "info")}</td>
                      <td class="mono">${partLink(w.parent_part_id)}</td>
                      <td>${esc(w.parent_description || "—")}</td>
                      <td class="num mono">${esc(fmtQty(w.cumulative_qty_per ?? w.qty_per))}</td>
                    </tr>
                  `).join("")}
                </tbody>
              </table>
            </div>
          ` : `<div class="card-body muted">Top-level assembly or standalone item — not consumed by parent BOMs.</div>`}
        </div>
      </div>
    `);
  }

  // 4. Open POs (ME23N), Open WOs (CO03), Open SOs (VA03) & MD04 Net Requirements
  if (showAll || section === "orders") {
    parts.push(`
      <div class="card">
        <div class="card-header">
          <div class="row" style="gap: 6px;">
            ${tcodeBadge("ME23N")} ${tcodeBadge("CO03")} ${tcodeBadge("VA03")}
            <h4 class="card-title">Open Supply &amp; Demand Orders</h4>
          </div>
          <div class="row" style="gap: 5px;">
            ${badge(`${openPos.length} PO`, openPos.length ? "info" : "neutral")}
            ${badge(`${openWos.length} WO`, openWos.length ? "accent" : "neutral")}
            ${badge(`${openSos.length} SO`, openSos.length ? "pass" : "neutral")}
          </div>
        </div>
        <div class="card-body stack" style="gap: 10px;">
          ${openPos.length ? `
            <div>
              <div class="control-label" style="margin-bottom: 5px;">Open Purchase Orders (ME23N)</div>
              <div class="table-wrap">
                <table class="data-table">
                  <thead><tr><th>PO ID</th><th>Plant / Vendor</th><th>Status</th><th class="num">Open Qty</th><th class="num">Unit Price</th></tr></thead>
                  <tbody>
                    ${openPos.flatMap((po) => (po.lines || []).map((l) => `
                      <tr>
                        <td class="mono"><strong>${esc(po.po_id)}</strong></td>
                        <td class="mono">${esc(po.plant)} · ${esc(po.vendor_id)}</td>
                        <td>${badge(fmtEnum(po.status), statusTone(po.status))}</td>
                        <td class="num mono">${esc(fmtQty(l.open_qty, l.unit))}</td>
                        <td class="num mono">${esc(fmtMoney(l.unit_price, po.currency))}</td>
                      </tr>
                    `)).join("")}
                  </tbody>
                </table>
              </div>
            </div>
          ` : `<div class="muted" style="font-size: 12px;">ME23N: No open purchase orders for this material.</div>`}

          ${openWos.length ? `
            <div>
              <div class="control-label" style="margin-bottom: 5px;">Open Work Orders (CO03)</div>
              <div class="table-wrap">
                <table class="data-table">
                  <thead><tr><th>WO ID</th><th>Role / Parent</th><th>Status</th><th class="num">Planned</th><th>Due</th></tr></thead>
                  <tbody>
                    ${openWos.map((wo) => `
                      <tr>
                        <td class="mono"><strong>${esc(wo.work_order_id)}</strong></td>
                        <td>${badge(fmtEnum(wo.role), wo.role === "produces" ? "accent" : "info")} ${wo.part_id && wo.part_id !== part.part_id ? partLink(wo.part_id) : ""}</td>
                        <td>${badge(fmtEnum(wo.status), statusTone(wo.status))}</td>
                        <td class="num mono">${esc(fmtQty(wo.planned_qty))}</td>
                        <td class="mono">${esc(fmtDate(wo.planned_due))}</td>
                      </tr>
                    `).join("")}
                  </tbody>
                </table>
              </div>
            </div>
          ` : `<div class="muted" style="font-size: 12px;">CO03: No open work orders making or consuming this material.</div>`}

          ${openSos.length ? `
            <div>
              <div class="control-label" style="margin-bottom: 5px;">Open Sales Orders (VA03)</div>
              <div class="table-wrap">
                <table class="data-table">
                  <thead><tr><th>SO ID</th><th>Customer</th><th>Status</th><th class="num">Open Ship</th><th>Promised</th></tr></thead>
                  <tbody>
                    ${openSos.flatMap((so) => (so.lines || []).map((l) => `
                      <tr>
                        <td class="mono"><strong>${esc(so.sales_order_id)}</strong></td>
                        <td class="mono">${esc(so.customer_id)}</td>
                        <td>${badge(fmtEnum(so.status), statusTone(so.status))}</td>
                        <td class="num mono">${esc(fmtQty(l.open_to_ship, l.unit))}</td>
                        <td class="mono">${esc(fmtDate(l.promised_date || so.promised_delivery_date))}</td>
                      </tr>
                    `)).join("")}
                  </tbody>
                </table>
              </div>
            </div>
          ` : `<div class="muted" style="font-size: 12px;">VA03: No open sales order lines for this material.</div>`}
        </div>
      </div>

      <div class="card">
        <div class="card-header">
          <div class="row" style="gap: 6px;">
            ${tcodeBadge("MD04", "Stock/Requirements Net Requirements")}
            <h4 class="card-title">MD04 Net Requirements</h4>
          </div>
          <div class="row" style="gap: 6px;">
            ${md04List ? badge(`Plant ${md04List.plant} · LLC ${md04List.llc ?? 0} · SS ${fmtQty(md04List.safety_stock)}`, "info") : badge("Not MRP-Planned", "neutral")}
            ${md04Exceptions.length ? badge(`${md04Exceptions.length} Exceptions`, "warn") : ""}
          </div>
        </div>
        <div class="card-body-flush">
          ${md04Rows.length ? `
            <div class="table-wrap" style="max-height: 220px; overflow-y: auto;">
              <table class="data-table">
                <thead>
                  <tr><th>Date</th><th>Element</th><th>Ref</th><th class="num">Δ Qty</th><th class="num">Avail</th></tr>
                </thead>
                <tbody>
                  ${md04Rows.slice(0, 20).map((r) => {
                    const chg = toNum(r.change_qty, 0);
                    const avail = toNum(r.available_qty, 0);
                    return `
                      <tr>
                        <td class="mono">${esc(fmtDate(r.date))}</td>
                        <td>${esc(formatPart360Md04Kind(r.kind))}</td>
                        <td class="mono">${esc(r.reference_id || "—")}</td>
                        <td class="num mono ${chg > 0 ? "text-pass" : chg < 0 ? "text-danger" : ""}">${chg > 0 ? "+" : ""}${esc(fmtQty(r.change_qty))}</td>
                        <td class="num mono ${avail < 0 ? "text-danger" : ""}"><strong>${esc(fmtQty(r.available_qty))}</strong></td>
                      </tr>
                    `;
                  }).join("")}
                </tbody>
              </table>
            </div>
          ` : `<div class="card-body muted">No time-phased MD04 timeline rows available for this material.</div>`}
          ${plannedOrders.length || md04Exceptions.length ? `
            <div class="card-body stack" style="gap: 6px; border-top: 1px solid var(--line);">
              ${plannedOrders.map((o) => `
                <div class="row-between" style="font-size: 12px;">
                  <span class="mono"><strong>${esc(o.id)}</strong> · ${esc(fmtEnum(o.kind || "order"))} · ${esc(o.plant || "")}</span>
                  <span class="mono">${esc(fmtQty(o.qty))} · Due ${esc(fmtDate(o.due_date))}</span>
                </div>
              `).join("")}
              ${md04Exceptions.map((ex) => `
                <div class="row-between" style="font-size: 12px;">
                  ${badge(fmtEnum(ex.kind || "exception"), statusTone(ex.kind || "warn"))}
                  <span>${esc(ex.message || ex.reference_id || "")}</span>
                </div>
              `).join("")}
            </div>
          ` : ""}
        </div>
      </div>
    `);
  }

  // 5. SAP S/4 + B1 Shadow-Diff Anomalies touching this part
  if (showAll || section === "anomalies") {
    parts.push(`
      <div class="card" ${sapAnomalies.length ? 'style="border-color: var(--danger-border);"' : ""}>
        <div class="card-header">
          <div class="row" style="gap: 6px;">
            ${tcodeBadge("LTMC", "SAP S/4 + B1 Shadow-Diff Audit")}
            <h4 class="card-title">SAP S/4 + B1 Anomalies (${sapAnomalies.length})</h4>
          </div>
          ${badge(sapAnomalies.length ? `${sapAnomalies.length} Touching SKU` : "Clean · 0 Anomalies", sapAnomalies.length ? "danger" : "pass")}
        </div>
        <div class="card-body stack" style="gap: 8px;">
          ${sapAnomalies.length ? sapAnomalies.map((a) => `
            <div class="part360-anomaly-item">
              <div class="row-between">
                <div class="row" style="gap: 6px;">
                  ${badge(fmtEnum(a.severity || "warning"), statusTone(a.severity || "warn"))}
                  <strong class="mono">${esc(a.code || "SAP-AUDIT")}</strong>
                  <span class="mono muted" style="font-size: 11px;">${esc(a.record_id || "")}</span>
                </div>
                <span class="mono muted" style="font-size: 11px;">${esc((a.entities || []).join(", "))}</span>
              </div>
              <div style="font-size: 12px;">${esc(a.description || "")}</div>
              ${a.remediation ? `<div class="muted" style="font-size: 11.5px;"><strong>Remediation:</strong> ${esc(a.remediation)}</div>` : ""}
            </div>
          `).join("") : `<div class="muted" style="font-size: 12px;">Zero SAP S/4HANA / Business One shadow-diff anomalies reference this SKU.</div>`}
        </div>
      </div>
    `);
  }

  return parts.join("");
}

let part360Ticket = 0;

async function openPart360(partId = "") {
  const ticket = ++part360Ticket;
  const cleanId = String(partId || "").trim();

  if (!cleanId) {
    openDrawer({
      title: "Material Master 360° · MM03 / MARA",
      subtitle: "Live workspace material directory & cross-module cockpit",
      html: loadingState("Loading live workspace material master…"),
      rawText: "",
    });

    const parts = await fetchLivePartsCatalog();
    if (ticket !== part360Ticket) return;

    const renderDirectoryRows = (filterText = "") => {
      const needle = filterText.trim().toLowerCase();
      const filtered = needle
        ? parts.filter((p) => {
            const id = String(p.part_id || p.id || "").toLowerCase();
            const desc = String(p.description || p.name || "").toLowerCase();
            return id.includes(needle) || desc.includes(needle);
          })
        : parts;
      if (!filtered.length) {
        return `<tr><td colspan="4" class="muted">No materials match "${esc(filterText)}". Press Enter to query directly.</td></tr>`;
      }
      return filtered.slice(0, 80).map((p) => {
        const id = typeof p === "string" ? p : (p.part_id || p.id || p.code || "");
        const desc = typeof p === "object" ? (p.description || p.name || "—") : "—";
        const onHand = typeof p === "object" && p.on_hand_total !== undefined ? fmtQty(p.on_hand_total, p.unit || "") : "—";
        const plantsStr = Array.isArray(p.plants) && p.plants.length ? p.plants.join(", ") : "—";
        return `
          <tr class="clickable" data-part-360="${esc(id)}">
            <td class="mono">
              <strong>${esc(id)}</strong>
              <div class="row" style="gap: 4px; margin-top: 2px;">
                ${p.mesh_url ? badge("3D", "accent") : ""}
                ${p.has_sap_anomalies ? badge("SAP Alert", "danger") : ""}
              </div>
            </td>
            <td>${esc(desc)}</td>
            <td class="num mono">${esc(onHand)}</td>
            <td class="mono muted">${esc(plantsStr)}</td>
          </tr>
        `;
      }).join("");
    };

    const html = `
      <div class="stack">
        <div class="row" style="gap: 6px;">
          ${tcodeBadge("MM03")} ${tcodeBadge("CS03")} ${tcodeBadge("CS15")} ${tcodeBadge("CK11N")} ${tcodeBadge("MD04")}
        </div>
        <form id="part360-lookup-form" class="row" style="gap: 8px;">
          <input id="part360-input" type="text" class="mono" style="flex: 1; min-width: 180px;" placeholder="Filter or enter Part ID (e.g. VT-MOTOR-IEC100, VT-MCR-600)…" autocomplete="off">
          <button type="submit" class="btn btn-primary">Inspect 360°</button>
        </form>
        ${parts.length ? `
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>
                  <th>Part ID</th>
                  <th>Description</th>
                  <th class="num">On-Hand</th>
                  <th>Plants</th>
                </tr>
              </thead>
              <tbody id="part360-dir-tbody">
                ${renderDirectoryRows("")}
              </tbody>
            </table>
          </div>
        ` : `<div class="empty-state"><strong>Enter a Part ID above</strong><div>Type any workspace material ID to inspect live 3D CAD, MATDOC stock, CS03/CS15 BOM, CK11N costing, and MD04 requirements.</div></div>`}
      </div>
    `;

    openDrawer({
      title: "Material Master 360° · MM03 / MARA",
      subtitle: `GET /api/parts · ${parts.length} live material${parts.length === 1 ? "" : "s"} indexed`,
      html,
      rawText: JSON.stringify(parts, null, 2),
    });

    const form = document.getElementById("part360-lookup-form");
    const inp = document.getElementById("part360-input");
    const tbody = document.getElementById("part360-dir-tbody");
    inp?.addEventListener("input", () => {
      if (tbody) tbody.innerHTML = renderDirectoryRows(inp.value);
    });
    form?.addEventListener("submit", (ev) => {
      ev.preventDefault();
      const q = inp?.value?.trim();
      if (q) openPart360(q);
    });
    inp?.focus();
    return;
  }

  openDrawer({
    title: `Material Master 360° · ${cleanId}`,
    subtitle: "MM03 · CS03 · CS15 · CK11N · MD04 · Fetching live dossier…",
    html: loadingState(`Loading live 360° dossier for ${cleanId}…`),
    rawText: "",
  });

  let detail = null;
  try {
    detail = await api.part360(cleanId);
    if (ticket !== part360Ticket) return;
  } catch (err) {
    if (ticket !== part360Ticket) return;
    openDrawer({
      title: `Material Master 360° · ${cleanId}`,
      subtitle: `GET /api/parts/${cleanId}/360`,
      html: `
        <div class="stack">
          ${errorBanner(err, { context: `Could not load Part 360° dossier for ${cleanId}` })}
          <div><button type="button" class="btn btn-subtle btn-sm" id="part360-back-btn">← Browse All Materials (MM03)</button></div>
        </div>
      `,
      rawText: JSON.stringify({ error: err?.message || String(err) }, null, 2),
    });
    document.getElementById("part360-back-btn")?.addEventListener("click", () => openPart360(""));
    return;
  }

  const part = detail?.part || { part_id: cleanId };
  const cost = detail?.cost_rollup || {};
  const stockPositions = Array.isArray(detail?.stock_positions) ? detail.stock_positions : [];
  const bomComponents = Array.isArray(detail?.bom_components) ? detail.bom_components : [];
  const whereUsed = Array.isArray(detail?.where_used) ? detail.where_used : [];
  const openOrdersCount =
    (detail?.open_purchase_orders?.length || 0) +
    (detail?.open_work_orders?.length || 0) +
    (detail?.open_sales_orders?.length || 0);
  const anomaliesCount = detail?.sap_anomalies?.length || 0;
  const ccy = cost.currency || stockPositions[0]?.currency || "USD";
  const rawJson = JSON.stringify(detail, null, 2);
  let activeSection = "all";

  const summaryHtml = `
    <div class="stack part360-root">
      <div class="part360-header">
        <div class="row-between">
          <div class="row" style="gap: 5px;">
            ${tcodeBadge("MM03")} ${tcodeBadge("CS03")} ${tcodeBadge("CS15")} ${tcodeBadge("CK11N")} ${tcodeBadge("MD04")}
          </div>
          <div class="row" style="gap: 5px;">
            <button type="button" class="btn btn-subtle btn-xs" id="part360-back-btn">← All Parts</button>
            <button type="button" class="btn btn-subtle btn-xs" data-part360-nav="ledger">Ledger</button>
            <button type="button" class="btn btn-subtle btn-xs" data-part360-nav="mrp">MD04</button>
          </div>
        </div>

        <div class="part360-title-block">
          <div class="row-between">
            <div>
              <div class="mono" style="font-size: 15px; font-weight: 700;">${esc(part.part_id || cleanId)}</div>
              <div style="font-size: 13px; color: var(--fg-2); margin-top: 2px;">${esc(part.description || "Material Master Record")}</div>
            </div>
            <div class="row" style="gap: 5px;">
              ${badge(`UoM: ${(part.unit || "ea").toUpperCase()}`, "info")}
              ${part.mesh_url ? badge("3D CAD Linked", "accent") : ""}
              ${anomaliesCount > 0 ? badge(`${anomaliesCount} SAP Alert${anomaliesCount === 1 ? "" : "s"}`, "danger") : badge("SAP Clean", "pass")}
            </div>
          </div>
          <div class="part360-meta-strip mono">
            <span>Std Cost: <strong>${part.standard_unit_cost ? esc(fmtMoney(part.standard_unit_cost, ccy)) : "—"}</strong></span>
            <span>Moving Avg: <strong>${part.moving_avg_unit_cost ? esc(fmtMoney(part.moving_avg_unit_cost, ccy)) : "—"}</strong></span>
            <span>Stock Pools: <strong>${stockPositions.length}</strong></span>
            <span>BOM / Where-Used: <strong>${bomComponents.length} / ${whereUsed.length}</strong></span>
          </div>
        </div>
      </div>

      ${part.mesh_url ? `
        <div class="part360-viewer">
          ${viewerHostHtml({
            id: "part360-viewer",
            src: part.mesh_url,
            mode: "select",
            height: 220,
            theme: state.theme,
            subtitle: "Live 3D CAD · Drag to orbit · Scroll to zoom",
          })}
        </div>
      ` : ""}

      <div class="tab-bar part360-section-tabs" role="tablist" aria-label="Part 360 sections">
        <button type="button" class="tab-btn active" data-p360-tab="all">360° All</button>
        <button type="button" class="tab-btn" data-p360-tab="stock">Stock (${stockPositions.length})</button>
        <button type="button" class="tab-btn" data-p360-tab="bom">BOM / Used (${bomComponents.length + whereUsed.length})</button>
        <button type="button" class="tab-btn" data-p360-tab="cost">CK11N Cost</button>
        <button type="button" class="tab-btn" data-p360-tab="orders">Orders &amp; MD04 (${openOrdersCount})</button>
        <button type="button" class="tab-btn" data-p360-tab="anomalies">Anomalies (${anomaliesCount})</button>
      </div>

      <div id="part360-tab-body" class="stack">
        ${renderPart360SectionHtml(detail, activeSection)}
      </div>

      <details>
        <summary class="muted" style="cursor: pointer; font-weight: 600;">Raw Live JSON Payload (GET /api/parts/${esc(cleanId)}/360)</summary>
        <pre class="code-block" style="margin-top: 8px;">${highlightArtifact(rawJson, "application/json")}</pre>
      </details>
    </div>
  `;

  openDrawer({
    title: `Part 360° · ${part.part_id || cleanId}`,
    subtitle: `GET /api/parts/${cleanId}/360 · MM03 · CS03 · CS15 · CK11N · MD04`,
    html: summaryHtml,
    rawText: rawJson,
  });

  if (part.mesh_url) {
    ensureViewerComponent();
    const viewerEl = document.getElementById("part360-viewer");
    const factsEl = document.getElementById("part360-viewer-facts");
    bindViewerTelemetry(viewerEl, factsEl);
  }

  document.getElementById("part360-back-btn")?.addEventListener("click", () => openPart360(""));
  document.querySelectorAll("[data-part360-nav]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const target = btn.dataset.part360Nav;
      closeDrawer();
      if (ROUTES[target]) currentLocation.hash = `#${target}`;
    });
  });

  const tabBody = document.getElementById("part360-tab-body");
  document.querySelectorAll("[data-p360-tab]").forEach((btn) => {
    btn.addEventListener("click", () => {
      activeSection = btn.dataset.p360Tab;
      document.querySelectorAll("[data-p360-tab]").forEach((b) =>
        b.classList.toggle("active", b.dataset.p360Tab === activeSection),
      );
      if (tabBody) tabBody.innerHTML = renderPart360SectionHtml(detail, activeSection);
    });
  });
}

// --- Health & Entity Boot ---
async function refreshHealth() {
  const dot = document.getElementById("health-dot");
  const wsName = document.getElementById("workspace-name");
  const wsMode = document.getElementById("workspace-mode");
  const eventsEl = document.getElementById("health-events");
  const versionEl = document.getElementById("health-version");

  try {
    const h = await api.health();
    state.health = h;
    if (dot) {
      dot.className = `status-dot ${h?.status === "ok" || h?.status === "healthy" ? "dot-pass" : "dot-warn"}`;
    }
    if (wsName) wsName.textContent = h?.workspace_name || h?.workspace || "BOMCAD Workspace";
    const pill = document.getElementById("workspace-pill");
    if (pill && h?.workspace) pill.title = `Workspace: ${h.workspace}`;
    const workspace = wsName.textContent;
    document.getElementById("operations-description").textContent = workspace;
    document.getElementById("engineering-description").textContent = workspace;
    if (state.route !== "books") setSource(workspace);
    if (wsMode) wsMode.textContent = h?.status === "ok" ? "Connected" : "Check connection";
    if (eventsEl) eventsEl.textContent = h?.event_count != null ? Number(h.event_count).toLocaleString("en-US") : "—";
    if (versionEl) versionEl.textContent = h?.version || "—";

    const companies = Array.isArray(h?.companies) ? h.companies : [];
    state.companies = companies;
    populateEntitySelector(companies);
  } catch (err) {
    if (dot) dot.className = "status-dot dot-danger";
    if (wsName) wsName.textContent = "Server unreachable";
    if (wsMode) wsMode.textContent = "Offline";
    document.getElementById("operations-description").textContent = "Server unreachable";
    if (state.route !== "books") setSource("Server unreachable");
    console.warn("Health check failed:", err);
  }
}

function syncEntitySelectTitle(sel) {
  if (!sel) return;
  const opt = sel.options?.[sel.selectedIndex];
  sel.title = opt?.title || opt?.textContent || "All legal entities";
}

function populateEntitySelector(companies) {
  const sel = document.getElementById("entity-select");
  if (!sel) return;
  const current = state.entity;
  const normalized = companies.map((c) => {
    if (typeof c === "string") return { code: c, label: c, title: c };
    const code = c.code || c.company || c.id || "";
    const ccy = c.functional_currency || c.currency || "";
    const name = c.legal_name || c.name || "";
    const label = [code, ccy ? `(${ccy})` : ""].filter(Boolean).join(" ");
    const title = [code, ccy ? `(${ccy})` : "", name ? `· ${name}` : ""].filter(Boolean).join(" ");
    return { code, label, title };
  }).filter((c) => c.code);

  sel.innerHTML = `<option value="" title="All legal entities">All companies</option>` +
    normalized.map((c) => `<option value="${esc(c.code)}" title="${esc(c.title)}">${esc(c.label)}</option>`).join("");
  if (normalized.some((c) => c.code === current)) {
    sel.value = current;
  } else {
    sel.value = "";
    state.entity = "";
  }
  syncEntitySelectTitle(sel);
  syncPersonaUi();
}

// --- Live SSE Ticker ---
function renderTicker() {
  const feed = document.getElementById("sse-feed");
  const countEl = document.getElementById("sse-count");
  if (countEl) countEl.textContent = `${state.liveEvents.length} live`;
  if (!feed) return;
  if (!state.liveEvents.length) {
    feed.innerHTML = `<span class="ticker-placeholder">Connected to <code>/api/stream</code> — live posted events appear here instantaneously.</span>`;
    return;
  }
  feed.innerHTML = state.liveEvents.slice(0, 12).map((ev, idx) => {
    const evType = ev.event_type || ev.type || "event";
    const co = ev.company || "";
    const agg = ev.aggregate_id || "";
    const ts = fmtRelativeTime(ev.occurred_at || ev.recorded_at || ev._receivedAt);
    return `
      <button type="button" class="ticker-chip" data-live-idx="${idx}" title="Inspect event payload">
        <span class="badge badge-accent">${esc(evType)}</span>
        ${co ? `<span class="mono">${esc(co)}</span>` : ""}
        ${agg ? `<span class="mono muted">${esc(agg)}</span>` : ""}
        ${ts ? `<span class="mono muted">${esc(ts)}</span>` : ""}
      </button>
    `;
  }).join("");
}

function initSse() {
  const dot = document.getElementById("sse-dot");
  const stateEl = document.getElementById("sse-state");
  connectEventStream({
    url: "/api/stream",
    onStatus(status) {
      if (stateEl) stateEl.textContent = status;
      if (dot) {
        dot.className = `status-dot ${status === "live" ? "dot-pass" : status === "connecting" || status === "reconnecting" ? "dot-warn" : "dot-danger"}`;
      }
    },
    onEvent(ev) {
      const item = { ...ev, _receivedAt: new Date().toISOString() };
      state.liveEvents.unshift(item);
      if (state.liveEvents.length > 100) state.liveEvents.length = 100;
      renderTicker();
      if (state.health && typeof state.health.event_count === "number") {
        state.health.event_count += 1;
        const el = document.getElementById("health-events");
        if (el) el.textContent = state.health.event_count.toLocaleString("en-US");
      }
      window.dispatchEvent(new CustomEvent("bomcad:sse-event", { detail: item }));
    },
  });
}

const smallScreen = window.matchMedia("(max-width: 960px)");
const sidebar = document.getElementById("sidebar");
const toggle = document.getElementById("sidebar-collapse-btn");
const scrim = document.getElementById("nav-scrim");
const areaMenu = document.getElementById("area-menu");
const compactSource = document.getElementById("compact-source");
const operationsLink = document.getElementById("open-operations");
const booksLink = document.getElementById("open-books");
const engineeringLink = document.getElementById("open-engineering");
const menus = document.querySelectorAll(".shell-menu");
const eventFilter = document.getElementById("entity-filter");

function syncSidebar() {
  const overlay = smallScreen.matches && sidebar.classList.contains("open");
  const visible = smallScreen.matches ? overlay : !state.sidebarCollapsed;
  toggle.setAttribute("aria-expanded", String(visible));
  toggle.title = visible ? "Hide sidebar ([)" : "Show sidebar ([)";
  toggle.setAttribute("aria-label", visible ? "Hide sidebar" : "Show sidebar");
  scrim.hidden = !overlay;
  document.getElementById("main-stage").inert = overlay;
}

function closeNavigation() {
  sidebar.classList.remove("open");
  syncSidebar();
}

function toggleNavigation() {
  if (smallScreen.matches) {
    sidebar.classList.toggle("open");
    syncSidebar();
    if (sidebar.classList.contains("open")) {
      sidebar.querySelector('div:not([hidden]) > .nav-group [aria-current="page"]')?.focus();
    } else {
      toggle.focus();
    }
  } else {
    applySidebarCollapsed(!state.sidebarCollapsed);
  }
}

function closeMenus(except) {
  for (const menu of menus) if (menu !== except) menu.open = false;
}

function updateArea(route) {
  const area = workArea(route);
  if (paired && area !== "engineering") state.role = paired.scope[area] || "auditor";
  const links = { engineering: engineeringLink, operations: operationsLink, books: booksLink };
  document.getElementById("area-name").textContent = area[0].toUpperCase() + area.slice(1);
  for (const [name, link] of Object.entries(links)) {
    document.getElementById(name + "-rail").hidden = name !== area;
    if (name === area) link.setAttribute("aria-current", "true");
    else link.removeAttribute("aria-current");
  }
  if (area === "operations") operationsLink.href = "#" + route;
  if (area === "engineering") engineeringLink.href = currentLocation.hash;
  setSource(area === "books" ? "Opening company…" : document.getElementById("workspace-name").textContent);
}

function showProject(ticket, project, title, view, push) {
  if (ticket !== state.renderTicket || parseRoute() !== "engineering") return;
  const hash = projectHash(view);
  if (currentLocation.hash !== hash) rememberView(hash, push);
  engineeringLink.href = hash;
  setSource(project);
  document.getElementById("engineering-description").textContent = project;
  document.title = `${title} · ${project} · Bomcad Engineering`;
}

function setSource(name) {
  compactSource.textContent = name;
  const area = document.getElementById("area-name").textContent;
  const summary = areaMenu.querySelector("summary");
  summary.setAttribute("aria-label", `${area}, ${name}. Switch area`);
  summary.title = `${area} · ${name}`;
}

function showBooksSection(ticket, current) {
  if (ticket !== state.renderTicket || parseRoute() !== "books") return;
  const company = current.company || "Choose a company";
  const { hash, push } = booksLocation(state.booksContext, current);
  state.booksContext = current;
  if (currentLocation.hash !== hash) rememberView(hash, push);
  booksLink.href = hash;
  setSource(company);
  document.getElementById("books-description").textContent = company;
  document.title = `${current.section} · ${company} · Bomcad Books`;
}

function syncRoleLabel() {
  const role = document.getElementById("role-select").selectedOptions[0]?.textContent || state.role;
  document.getElementById("current-role").textContent = role;
  document.querySelector("#access-menu summary").setAttribute("aria-label", "Test role, " + role);
}

function wireNavigation() {
  for (const menu of menus) {
    menu.addEventListener("toggle", () => {
      if (menu.open) closeMenus(menu);
    });
  }
  document.addEventListener("pointerdown", (event) => closeMenus(event.target.closest(".shell-menu")));
  document.addEventListener("focusin", (event) => closeMenus(event.target.closest(".shell-menu")));
  areaMenu.addEventListener("click", (event) => {
    const link = event.target.closest("a");
    if (!link) return;
    if (link.hasAttribute("aria-current")) event.preventDefault();
    closeMenus();
  });
  smallScreen.addEventListener("change", closeNavigation);
  scrim.addEventListener("click", closeNavigation);
  toggle.addEventListener("click", toggleNavigation);
  sidebar.addEventListener("click", (event) => {
    if (event.target.closest("a.nav-item")) closeNavigation();
  });
}

function parseRoute() {
  return destination(currentLocation.hash, ROUTES).route;
}

function buildContext(ticket) {
  return {
    engineeringRail: document.getElementById("engineering-rail"),
    setProject: (...args) => showProject(ticket, ...args),
    booksRail: document.getElementById("books-rail"),
    booksSection: destination(currentLocation.hash, ROUTES).section,
    setBooksContext: current => showBooksSection(ticket, current),
    closeNavigation,
    api,
    get role() { return state.role; },
    get entity() { return state.route === "overview" ? state.entity : ""; },
    get theme() { return state.theme; },
    get themeMode() { return state.themeMode; },
    setThemeMode(mode) { applyThemeMode(mode, { announce: true }); },
    get density() { return state.density; },
    setDensity(mode) { applyDensity(mode, { announce: true }); },
    get sidebarCollapsed() { return state.sidebarCollapsed; },
    setSidebarCollapsed(collapsed) { applySidebarCollapsed(collapsed); },
    get health() { return state.health; },
    get companies() { return state.companies; },
    get liveEvents() { return state.liveEvents; },
    navigate(route) {
      if (Object.hasOwn(ROUTES, route)) currentLocation.hash = `#${route}`;
    },
    toast: showToast,
    openDrawer,
    openCodeDrawer,
    openPalette(initialQuery = "") {
      state.palette?.open(initialQuery);
    },
    openPart360(partId = "") {
      return openPart360(partId);
    },
    refreshHealth,
    setCompanies(companies) {
      if (Array.isArray(companies) && companies.length) {
        state.companies = companies;
        populateEntitySelector(companies);
      }
    },
    reload: () => renderActiveRoute(),
  };
}

async function renderActiveRoute() {
  const route = parseRoute();
  if (paired && !paired.scope[workArea(route)]) {
    paired.back();
    return;
  }
  state.route = route;
  const ticket = ++state.renderTicket;
  state.booksContext = null;
  closeMenus();
  closeDrawer();
  closeNavigation();
  updateArea(route);
  document.getElementById("filter-storage").append(eventFilter);

  if (typeof state.activeCleanup === "function") {
    try { state.activeCleanup(); } catch { /* noop */ }
    state.activeCleanup = null;
  }

  document.querySelectorAll(".nav-item[data-route]").forEach((el) => {
    const active = el.dataset.route === route;
    el.classList.toggle("active", active);
    if (active) el.setAttribute("aria-current", "page");
    else el.removeAttribute("aria-current");
  });


  const stage = document.getElementById("main-stage");
  if (!stage) return;
  stage.dataset.activeRoute = route;
  document.body.dataset.route = route;

  const def = ROUTES[route];
  document.title = `${def.title} · ${route === "books" ? "Bomcad" : document.getElementById("workspace-name").textContent + " · Bomcad"}`;
  stage.scrollTop = 0;
  stage.innerHTML = loadingState(`Opening ${def.title}…`);

  try {
    const cleanup = await def.render(stage, buildContext(ticket), () => state.renderTicket !== ticket);
    if (state.renderTicket !== ticket) {
      if (typeof cleanup === "function" && route !== "books") cleanup();
      return;
    }
    document.getElementById("overview-entity-slot")?.append(eventFilter);
    if (typeof cleanup === "function") {
      state.activeCleanup = cleanup;
    }
    syncAllViewerThemes(state.theme);
  } catch (err) {
    if (state.renderTicket !== ticket) return;
    stage.innerHTML = errorBanner(err, { context: `Failed to render ${def.title}` });
  }
}

// --- Event Wiring ---
function wireControls() {
  const roleSel = document.getElementById("role-select");
  const actorBadge = document.getElementById("actor-badge");
  if (roleSel) {
    roleSel.value = ROLES.some((r) => r.id === state.role) ? state.role : "admin";
    if (!paired) state.role = roleSel.value;
    if (actorBadge) actorBadge.textContent = getActorForRole(state.role);
    roleSel.addEventListener("change", () => {
      if (!paired) state.role = roleSel.value;
      remember("bomcad.erp.role", state.role);
      if (actorBadge) actorBadge.textContent = getActorForRole(state.role);
      syncPersonaUi();
      showToast(`Test role changed to ${roleSel.selectedOptions[0].textContent}`, "pass", { key: "role", durationMs: 2200 });
      renderActiveRoute();
    });
  }

  const entitySel = document.getElementById("entity-select");
  if (entitySel) {
    entitySel.addEventListener("change", () => {
      state.entity = entitySel.value;
      remember("bomcad.erp.entity", state.entity);
      syncEntitySelectTitle(entitySel);
      syncPersonaUi();
    });
  }

  document.querySelectorAll(".persona-btn[data-persona]").forEach((btn) => {
    btn.addEventListener("click", () => activatePersona(btn.dataset.persona));
  });
  syncPersonaUi();

  // 2-Mode Density Segmented Control (`Comfortable` | `Dense`)
  document.querySelectorAll("#density-toggle [data-density-mode]").forEach((btn) => {
    btn.addEventListener("click", () => applyDensity(btn.dataset.densityMode, { announce: true }));
  });

  // 3-Way Theme Segmented Control (`Light` | `Dark` | `System`)
  document.querySelectorAll("#theme-toggle [data-theme-mode]").forEach((btn) => {
    btn.addEventListener("click", () => applyThemeMode(btn.dataset.themeMode, { announce: true }));
  });

  // Live OS color-scheme listener when `System` mode is active
  if (colorSchemeMedia) {
    const onSchemeChange = () => {
      if (state.themeMode === "system") {
        applyThemeMode("system", { announce: false });
      }
    };
    if (typeof colorSchemeMedia.addEventListener === "function") {
      colorSchemeMedia.addEventListener("change", onSchemeChange);
    } else if (typeof colorSchemeMedia.addListener === "function") {
      colorSchemeMedia.addListener(onSchemeChange);
    }
  }

  wireNavigation();

  // Universal ⌘K Command Palette & SAP T-Code Launcher
  state.palette = createCommandPalette({
    getArea: () => workArea(state.route),
    access: paired?.scope,
    getCompanies: () => state.companies,
    fetchParts: fetchLivePartsCatalog,
    onNavigate(route, item) {
      if (item?.isSapTcode) {
        showToast(`${item.code} → ${item.title}`, "pass", { key: "tcode", durationMs: 2000 });
      }
      if (route.startsWith("engineering/")) {
        const previous = projectLocation(engineeringLink.hash);
        const target = projectLocation(route);
        previous.section = target.section;
        if (route.includes("mode=")) previous.mode = target.mode;
        currentLocation.hash = projectHash(previous);
      } else if (route.startsWith("books/") && destination(route, ROUTES).section) {
        currentLocation.hash = "#" + route;
      } else if (parseRoute() === route) {
        renderActiveRoute();
      } else if (ROUTES[route]) {
        currentLocation.hash = `#${route}`;
      }
    },
    onPersona(personaId) {
      activatePersona(personaId);
    },
    onEntity(entityCode) {
      setEntityScope(entityCode);
    },
    onDensity(densityMode) {
      applyDensity(densityMode, { announce: true });
    },
    onThemeMode(themeMode) {
      applyThemeMode(themeMode, { announce: true });
    },
    onToggleSidebar() {
      toggleNavigation();
    },
    onPart360(partId) {
      openPart360(partId);
    },
  });

  document.getElementById("palette-trigger")?.addEventListener("click", () => {
    closeMenus();
    state.palette?.open("");
  });

  document.getElementById("refresh-btn")?.addEventListener("click", async () => {
    await refreshHealth();
    await renderActiveRoute();
  });


  document.getElementById("drawer-close")?.addEventListener("click", closeDrawer);
  document.getElementById("drawer-backdrop")?.addEventListener("click", closeDrawer);
  document.getElementById("drawer-copy")?.addEventListener("click", async () => {
    if (!state.drawerRawText) return;
    try {
      await navigator.clipboard.writeText(state.drawerRawText);
      showToast("Copied payload to clipboard", "pass");
    } catch {
      showToast("Clipboard copy blocked by browser", "danger");
    }
  });

  // Global delegated trigger for clickable Part 360° links/rows (capture phase prevents
  // enclosing clickable table rows from re-rendering/swallowing the event; reads via
  // getAttribute because HTML dataset maps `data-part-360` to `dataset["part-360"]`, not `dataset.part360`).
  document.addEventListener("click", (ev) => {
    const target = ev.target?.nodeType === 1 ? ev.target : ev.target?.parentElement;
    const el = target?.closest?.("[data-part-360]");
    if (!el) return;
    const pid = (
      el.getAttribute?.("data-part-360") ||
      el.dataset?.["part-360"] ||
      el.dataset?.part360 ||
      ""
    ).trim();
    if (!pid) return;
    ev.preventDefault?.();
    ev.stopPropagation?.();
    openPart360(pid);
  }, true);

  document.getElementById("sse-feed")?.addEventListener("click", (ev) => {
    const btn = ev.target.closest("[data-live-idx]");
    if (!btn) return;
    const item = state.liveEvents[Number(btn.dataset.liveIdx)];
    if (!item) return;
    openCodeDrawer({
      title: `Live Event · ${item.event_type || "event"}`,
      subtitle: `${item.company || ""} · ${item.aggregate_type || ""}/${item.aggregate_id || ""}`,
      content: JSON.stringify(item, null, 2),
      contentType: "application/json",
    });
  });

  document.getElementById("sse-inspect-btn")?.addEventListener("click", async () => {
    try {
      const events = await api.events({ company: state.entity, limit: 50 });
      const list = Array.isArray(events) ? events : (events?.events || []);
      openCodeDrawer({
        title: "Live Append-Only Event Store",
        subtitle: `GET /api/events · ${list.length} latest envelopes`,
        content: JSON.stringify(list, null, 2),
        contentType: "application/json",
      });
    } catch (err) {
      showToast(err.message, "danger");
    }
  });

  if (paired) {
    document.addEventListener("click", event => {
      const link = event.target.closest('a[href^="#"]');
      if (!link || event.defaultPrevented) return;
      event.preventDefault();
      currentLocation.hash = link.getAttribute("href");
    });
  } else {
    window.addEventListener("hashchange", () => renderActiveRoute());
  }
  window.addEventListener("keydown", (ev) => {
    if (document.querySelector("dialog[open]")) return;
    // ⌘K / Ctrl+K opens or closes search.
    if ((ev.metaKey || ev.ctrlKey) && !ev.altKey && ev.key.toLowerCase() === "k") {
      ev.preventDefault();
      closeMenus();
      state.palette?.toggle();
      return;
    }

    if (ev.key === "Escape") {
      const menu = document.querySelector(".shell-menu[open]");
      if (menu) {
        closeMenus();
        menu.querySelector("summary").focus();
        return;
      }
      if (!scrim.hidden) {
        toggleNavigation();
        return;
      }
      if (state.palette?.isOpen()) {
        state.palette.close();
      } else {
        closeDrawer();
      }
      return;
    }

    // Single-key ergonomic shortcuts when not typing in an input or inside palette
    if (ev.metaKey || ev.ctrlKey || ev.altKey || state.palette?.isOpen() || isTypingTarget(ev.target)) {
      return;
    }

    if (ev.key === "d" || ev.key === "D") {
      ev.preventDefault();
      applyDensity(state.density === "dense" ? "comfortable" : "dense", { announce: true });
    } else if (ev.key === "[") {
      ev.preventDefault();
      toggleNavigation();
    } else if (ev.key === "r" || ev.key === "R") {
      ev.preventDefault();
      refreshHealth().then(() => renderActiveRoute());
    }
  });
}

// --- Boot ---
async function main() {
  updateArea(parseRoute());
  applyDensity(state.density, { announce: false });
  applyThemeMode(state.themeMode, { announce: false });
  applySidebarCollapsed(state.sidebarCollapsed);
  wireControls();
  ensureViewerComponent();
  if (!paired) initSse();
  await refreshHealth();
  await renderActiveRoute();
}

main();
