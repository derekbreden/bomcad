// BOMCAD Browser ERP Workbench — Main Controller & Router
// Zero-build ES module SPA backed 100% by live `bomcad serve` endpoints.

import { BomcadApiClient, ROLES, connectEventStream } from "./lib/api.js";
import { esc, fmtRelativeTime, highlightArtifact } from "./lib/format.js";
import { errorBanner, loadingState, syncAllViewerThemes } from "./lib/ui.js";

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

const ROUTES = {
  overview: { title: "Executive Overview", render: renderOverview },
  configurator: { title: "3D Variant CPQ Configurator", render: renderConfigurator },
  mrp: { title: "Time-Phased MRP (MD04) & What-If", render: renderMrp },
  ledger: { title: "Stock Ledger, Procurement & HSM", render: renderLedger },
  finance: { title: "Universal Journal & Financials", render: renderFinance },
  "eto-ecm": { title: "ETO Projects & 3D ECO Blast Radius", render: renderEtoEcm },
  "sap-atp": { title: "SAP Audit, Multi-ATP & Wire Protocols", render: renderSapAtp },
  compliance: { title: "7-Country Compliance & Printable PDFs", render: renderCompliance },
  field: { title: "As-Built 3D Field Digital Twin", render: renderField },
  mes: { title: "3D Shop-Floor MES Kiosk", render: renderMes },
  "wms-pm": { title: "WMS Barcode & Plant Maintenance", render: renderWmsPm },
  copilots: { title: "Agentic Copilots & Human Approval Queue", render: renderCopilots },
};

const PERSONAS = {
  engineer: {
    id: "engineer",
    label: "Engineer",
    role: "engineer",
    entity: "",
    home: "configurator",
    focus: ["configurator", "eto-ecm", "field"],
  },
  buyer: {
    id: "buyer",
    label: "Buyer",
    role: "buyer",
    entity: "",
    home: "ledger",
    focus: ["ledger", "copilots", "overview"],
  },
  planner: {
    id: "planner",
    label: "Planner",
    role: "planner",
    entity: "",
    home: "mrp",
    focus: ["mrp", "wms-pm", "sap-atp"],
  },
  shop_floor: {
    id: "shop_floor",
    label: "Shop Floor",
    role: "shop_floor",
    entity: "",
    home: "mes",
    focus: ["mes", "wms-pm"],
  },
  cfo: {
    id: "cfo",
    label: "CFO",
    role: "accountant",
    entity: "",
    home: "finance",
    focus: ["finance", "compliance", "overview"],
  },
  mx_sales: {
    id: "mx_sales",
    label: "MX Sales",
    role: "sales",
    entity: "MX01",
    home: "sap-atp",
    focus: ["sap-atp", "field", "configurator"],
  },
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
  const focusSet = new Set(persona?.focus || []);

  document.querySelectorAll(".persona-btn[data-persona]").forEach((btn) => {
    const isActive = btn.dataset.persona === activeId;
    btn.classList.toggle("active", isActive);
    btn.setAttribute("aria-pressed", isActive ? "true" : "false");
  });

  document.querySelectorAll(".nav-item[data-route]").forEach((el) => {
    el.classList.toggle("persona-focus", focusSet.has(el.dataset.route));
  });

  const tag = document.getElementById("persona-active-tag");
  if (tag) {
    const roleLabel = ROLES.find((r) => r.id === state.role)?.label || state.role;
    tag.textContent = persona ? persona.label : roleLabel;
  }
}

function activatePersona(personaId) {
  const persona = PERSONAS[personaId];
  if (!persona) return;

  state.role = persona.role;
  state.entity = persona.entity;
  localStorage.setItem("bomcad.erp.role", state.role);
  localStorage.setItem("bomcad.erp.entity", state.entity);

  const roleSel = document.getElementById("role-select");
  if (roleSel) roleSel.value = state.role;

  const entitySel = document.getElementById("entity-select");
  if (entitySel) {
    if (persona.entity && !Array.from(entitySel.options).some((opt) => opt.value === persona.entity)) {
      const opt = document.createElement("option");
      opt.value = persona.entity;
      opt.textContent = persona.entity;
      entitySel.appendChild(opt);
    }
    entitySel.value = persona.entity;
  }

  const actorBadge = document.getElementById("actor-badge");
  if (actorBadge) actorBadge.textContent = getActorForRole(state.role);

  syncPersonaUi(persona.id);
  showToast(
    `Persona: ${persona.label} · Role: ${state.role}${state.entity ? ` · Entity: ${state.entity}` : " · All Entities"}`,
    "pass",
    { key: "role", durationMs: 2200 },
  );

  if (parseRoute() === persona.home) {
    renderActiveRoute();
  } else {
    location.hash = `#${persona.home}`;
  }
}

const state = {
  route: "overview",
  role: localStorage.getItem("bomcad.erp.role") || "admin",
  entity: localStorage.getItem("bomcad.erp.entity") || "",
  theme: loadInitialTheme(),
  health: null,
  companies: [],
  liveEvents: [],
  drawerRawText: "",
  activeCleanup: null,
  renderTicket: 0,
};

function loadInitialTheme() {
  const saved = localStorage.getItem("bomcad.erp.theme");
  if (saved === "light" || saved === "dark") return saved;
  return window.matchMedia?.("(prefers-color-scheme: dark)")?.matches ? "dark" : "light";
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

function openDrawer({ title, subtitle = "", html = "", rawText = "" }) {
  const drawer = document.getElementById("inspector-drawer");
  const backdrop = document.getElementById("drawer-backdrop");
  const titleEl = document.getElementById("drawer-title");
  const subEl = document.getElementById("drawer-subtitle");
  const bodyEl = document.getElementById("drawer-body");
  if (!drawer || !backdrop || !bodyEl) return;
  titleEl.textContent = title || "Inspector";
  subEl.textContent = subtitle || "";
  bodyEl.innerHTML = html;
  state.drawerRawText = rawText || "";
  drawer.hidden = false;
  backdrop.hidden = false;
}

function closeDrawer() {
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

// --- Theme ---
function applyTheme(theme) {
  state.theme = theme === "dark" ? "dark" : "light";
  document.documentElement.setAttribute("data-theme", state.theme);
  localStorage.setItem("bomcad.erp.theme", state.theme);
  const icon = document.getElementById("theme-icon");
  if (icon) icon.textContent = state.theme === "dark" ? "☾" : "☀";
  syncAllViewerThemes(state.theme);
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
    if (wsMode) wsMode.textContent = String(h?.mode || "LIVE").toUpperCase();
    if (eventsEl) eventsEl.textContent = h?.event_count != null ? Number(h.event_count).toLocaleString("en-US") : "—";
    if (versionEl) versionEl.textContent = h?.version || "—";

    const companies = Array.isArray(h?.companies) ? h.companies : [];
    state.companies = companies;
    populateEntitySelector(companies);
  } catch (err) {
    if (dot) dot.className = "status-dot dot-danger";
    if (wsName) wsName.textContent = "Server unreachable";
    if (wsMode) wsMode.textContent = "OFFLINE";
    console.warn("Health check failed:", err);
  }
}

function populateEntitySelector(companies) {
  const sel = document.getElementById("entity-select");
  if (!sel) return;
  const current = state.entity;
  const normalized = companies.map((c) => {
    if (typeof c === "string") return { code: c, label: c };
    const code = c.code || c.company || c.id || "";
    const ccy = c.functional_currency || c.currency || "";
    const name = c.legal_name || c.name || "";
    return { code, label: [code, ccy ? `(${ccy})` : "", name ? `· ${name}` : ""].filter(Boolean).join(" ") };
  }).filter((c) => c.code);

  sel.innerHTML = `<option value="">All Entities</option>` +
    normalized.map((c) => `<option value="${esc(c.code)}">${esc(c.label)}</option>`).join("");
  if (normalized.some((c) => c.code === current)) {
    sel.value = current;
  } else {
    sel.value = "";
    state.entity = "";
  }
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

// --- Routing & View Execution ---
function parseRoute() {
  const raw = (location.hash || "#overview").replace(/^#\/?/, "").split("?")[0].trim();
  return ROUTES[raw] ? raw : "overview";
}

function buildContext() {
  return {
    api,
    get role() { return state.role; },
    get entity() { return state.entity; },
    get theme() { return state.theme; },
    get health() { return state.health; },
    get companies() { return state.companies; },
    get liveEvents() { return state.liveEvents; },
    navigate(route) {
      if (ROUTES[route]) location.hash = `#${route}`;
    },
    toast: showToast,
    openDrawer,
    openCodeDrawer,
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
  state.route = route;
  const ticket = ++state.renderTicket;

  if (typeof state.activeCleanup === "function") {
    try { state.activeCleanup(); } catch { /* noop */ }
    state.activeCleanup = null;
  }

  document.querySelectorAll(".nav-item[data-route]").forEach((el) => {
    el.classList.toggle("active", el.dataset.route === route);
  });
  document.getElementById("sidebar")?.classList.remove("open");

  const stage = document.getElementById("main-stage");
  if (!stage) return;

  const def = ROUTES[route];
  document.title = `${def.title} · BOMCAD ERP`;
  stage.innerHTML = loadingState(`Loading ${def.title} from live server…`);

  try {
    const cleanup = await def.render(stage, buildContext(), () => state.renderTicket !== ticket);
    if (state.renderTicket === ticket && typeof cleanup === "function") {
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
    state.role = roleSel.value;
    if (actorBadge) actorBadge.textContent = getActorForRole(state.role);
    roleSel.addEventListener("change", () => {
      state.role = roleSel.value;
      localStorage.setItem("bomcad.erp.role", state.role);
      if (actorBadge) actorBadge.textContent = getActorForRole(state.role);
      syncPersonaUi();
      showToast(`Active RBAC header: X-Bomcad-Role: ${state.role}`, "pass", { key: "role", durationMs: 2200 });
      renderActiveRoute();
    });
  }

  const entitySel = document.getElementById("entity-select");
  if (entitySel) {
    entitySel.addEventListener("change", () => {
      state.entity = entitySel.value;
      localStorage.setItem("bomcad.erp.entity", state.entity);
      syncPersonaUi();
      renderActiveRoute();
    });
  }

  document.querySelectorAll(".persona-btn[data-persona]").forEach((btn) => {
    btn.addEventListener("click", () => activatePersona(btn.dataset.persona));
  });
  syncPersonaUi();

  document.getElementById("theme-toggle")?.addEventListener("click", () => {
    applyTheme(state.theme === "dark" ? "light" : "dark");
  });

  document.getElementById("refresh-btn")?.addEventListener("click", async () => {
    await refreshHealth();
    await renderActiveRoute();
  });

  document.getElementById("nav-toggle")?.addEventListener("click", () => {
    document.getElementById("sidebar")?.classList.toggle("open");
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

  window.addEventListener("hashchange", () => renderActiveRoute());
  window.addEventListener("keydown", (ev) => {
    if (ev.key === "Escape") closeDrawer();
  });
}

// --- Boot ---
async function main() {
  applyTheme(state.theme);
  wireControls();
  ensureViewerComponent();
  initSse();
  await refreshHealth();
  await renderActiveRoute();
}

main();
