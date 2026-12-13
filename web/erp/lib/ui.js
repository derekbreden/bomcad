// Reusable UI component builders for BOMCAD ERP Workbench.

import { esc, resolveMeshUrl } from "./format.js";

export function badge(label, tone = "neutral") {
  return `<span class="badge badge-${tone}">${esc(label)}</span>`;
}

export function tcodeBadge(code, title = "") {
  const titleAttr = title ? ` title="${esc(title)}"` : "";
  return `<span class="tcode-pill mono"${titleAttr}>${esc(code)}</span>`;
}

export function partLink(partId, label = "") {
  const id = String(partId || "").trim();
  if (!id) return "—";
  const text = label || id;
  return `<button type="button" class="part-link mono" data-part-360="${esc(id)}" title="Open Part 360° inspector (MM03) for ${esc(id)}">${esc(text)}</button>`;
}

export function kpiCard({ label, value = "", valueHtml = "", meta = "", tone = "", badgeText = "", badgeTone = "neutral" }) {
  const toneClass = tone ? ` tone-${tone}` : "";
  const badgeHtml = badgeText ? badge(badgeText, badgeTone) : "";
  const renderedValue = valueHtml ? valueHtml : esc(value);
  return `
    <div class="kpi-card${toneClass}">
      <div class="kpi-label"><span>${esc(label)}</span>${badgeHtml}</div>
      <div class="kpi-value${valueHtml ? " kpi-value-multi" : ""}">${renderedValue}</div>
      ${meta ? `<div class="kpi-meta" title="${esc(meta)}">${esc(meta)}</div>` : ""}
    </div>
  `;
}

export function banner({ title, message, tone = "info", actionHtml = "" }) {
  return `
    <div class="banner banner-${tone}" role="alert">
      <div>
        ${title ? `<div class="banner-title">${esc(title)}</div>` : ""}
        <div>${esc(message)}</div>
      </div>
      ${actionHtml ? `<div>${actionHtml}</div>` : ""}
    </div>
  `;
}

export function errorBanner(err, { context = "API request failed" } = {}) {
  if (err?.isUnauthorized) {
    const status = err.status || 403;
    const roleSuffix = err.role ? ` — Role: ${err.role}` : "";
    return banner({
      tone: "danger",
      title: `Access denied (HTTP ${status})${roleSuffix}`,
      message: err.message || "Your current role cannot perform this action.",
    });
  }
  return banner({
    tone: "danger",
    title: context,
    message: err?.message || String(err),
  });
}

export function emptyState(title, message = "") {
  return `
    <div class="empty-state">
      <strong>${esc(title)}</strong>
      ${message ? `<div>${esc(message)}</div>` : ""}
    </div>
  `;
}

export function loadingState(message = "Loading live engine state…") {
  return `
    <div class="loading-shell">
      <div class="spinner"></div>
      <div>${esc(message)}</div>
    </div>
  `;
}

export function progressBar(pct, { warnAt = 85, dangerAt = 100 } = {}) {
  const n = Number(pct) || 0;
  const clamped = Math.max(0, Math.min(100, n));
  const cls = n > dangerAt ? "fill-danger" : n >= warnAt ? "fill-warn" : "fill-pass";
  return `
    <div class="bar-track" title="${n.toFixed(1)}%">
      <div class="bar-fill ${cls}" style="width: ${clamped.toFixed(1)}%"></div>
    </div>
  `;
}

/**
 * Renders a `<bomcad-viewer>` host container synced to the workbench's current light/dark theme.
 */
export function viewerHostHtml({ id, src = "", mode = "select", height = 420, theme = "light", subtitle = "" }) {
  const resolved = resolveMeshUrl(src);
  const srcAttr = resolved ? ` src="${esc(resolved)}"` : "";
  return `
    <div class="viewer-shell">
      <bomcad-viewer id="${esc(id)}"${srcAttr} mode="${esc(mode)}" theme="${esc(theme)}" style="height: ${height}px"></bomcad-viewer>
      <div class="viewer-meta-bar">
        <span id="${esc(id)}-facts" class="mono muted">${resolved ? `Loading ${esc(resolved)}…` : "No 3D scene loaded"}</span>
        <span class="muted">${esc(subtitle)}</span>
      </div>
    </div>
  `;
}

/**
 * Wires standard load/error/select/pick telemetry onto a mounted `<bomcad-viewer>`.
 */
export function bindViewerTelemetry(viewerEl, factsEl, { onLoad, onPick, onSelect, onError } = {}) {
  if (!viewerEl) return;
  viewerEl.addEventListener("load", (ev) => {
    const d = ev.detail || {};
    const size =
      d.bounds?.min && d.bounds?.max
        ? d.bounds.max.map((v, i) => (v - d.bounds.min[i]).toFixed(1)).join(" × ") + " mm"
        : "";
    if (factsEl) {
      const digest = d.digest ? `sha256 ${String(d.digest).slice(0, 10)}` : "";
      const solids = Array.isArray(d.solids) ? `${d.solids.length} solids` : "";
      const tris = typeof d.triangles === "number" ? `${d.triangles.toLocaleString("en-US")} tris` : "";
      factsEl.textContent = [solids, tris, size, digest].filter(Boolean).join(" · ") || "3D scene loaded";
    }
    onLoad?.(d);
  });
  viewerEl.addEventListener("error", (ev) => {
    const msg = ev.detail?.message || "Failed to load 3D mesh";
    if (factsEl) {
      factsEl.textContent = `3D viewer error: ${msg}`;
      factsEl.classList.add("text-danger");
    }
    onError?.(ev.detail);
  });
  if (onPick) {
    viewerEl.addEventListener("pick", (ev) => onPick(ev.detail));
  }
  if (onSelect) {
    viewerEl.addEventListener("select", (ev) => onSelect(ev.detail));
  }
}

const STATUS_DANGER_RE =
  /(?:^|[^a-z0-9])(not_valid|not_balanced|not_reconciled|not_verified|not_approved|not_ok|out_of_service|non_interchangeable|non_compliant|past_due|blocked|breach|breached|clash|clashes|interference|interference_fit|error|errors|critical|fail|failed|fails|failing|failure|false|invalid|invalid_constraints|invalidated|shortage|overdue|scrap|cancel|canceled|cancelled|rejected|denied|refused|unable|void|voided|aborted|halted|fault|faulty|damaged|defective|quarantined|disqualified|malformed|corrupt|corrupted|unbalanced|imbalanced|unreconciled|unverified|unapproved|disapproved|incomplete|unmatched|mismatch|mismatched|missing|overload|overloaded|breakdown|red|cuts|ncr|decommissioned|uncommissioned|broken|revoked|expired)(?:$|[^a-z0-9])/;

const STATUS_WARN_RE =
  /(?:^|[^a-z0-9])(partially_received|partially_shipped|partially|pending_approval|in_transit|scheduled_pm|soft_closed|on_hold|at_risk|not_closed|unclosed|under_repair|adapter_kit|warn|warning|warnings|expedite|defer|deferred|provisional|pending|quarantine|rework|adapter|partial|draft|drafted|split|intercompany|amber|paused|tight|loose|high|waiting|urgent|locked|hold|delayed|late)(?:$|[^a-z0-9])/;

const STATUS_NEGATION_RE =
  /(?:^|[^a-z0-9])(not|non|no|never|un|de|dis|mis|zero|cannot|can['\u2019]t|does_not|doesn['\u2019]t|did_not|didn['\u2019]t|isn['\u2019]t|aren['\u2019]t|wasn['\u2019]t|weren['\u2019]t|won['\u2019]t|failed_to|out_of|in_valid|interference)(?:$|[^a-z0-9])/;

const STATUS_ZERO_COUNT_RE = /(?:^|[^a-z0-9.])0(?:\.0+)?(?=$|[^a-z0-9.])/;

const STATUS_PASS_RE =
  /(?:^|[^a-z0-9])(in_service|local_stock|drop_in|use_as_is|verified|pass|passed|valid|balanced|reconciled|clean|complete|completed|closed|approved|executed|implemented|commissioned|operational|unlocked|green|fits|fit|shipped|packed|picked|received|keep|ok|healthy|matched|compliant)(?:$|[^a-z0-9])/;

const STATUS_INFO_RE =
  /(?:^|[^a-z0-9])(in_progress|frozen|engineered|released|active|open|running|queued|make|buy|transfer|info|picking|preventive|calibration|ordered|planned|scheduled|submitted)(?:$|[^a-z0-9])/;

export function statusTone(status) {
  const s = String(status || "")
    .trim()
    .replace(/([a-z0-9])([A-Z])/g, "$1_$2")
    .toLowerCase()
    .replace(/[\s-]+/g, "_")
    .replace(/_+/g, "_")
    .replace(/^_|_$/g, "");
  if (!s) return "neutral";
  if (STATUS_DANGER_RE.test(s)) return "danger";
  if (STATUS_WARN_RE.test(s)) return "warn";
  if (s === "unrestricted") return "neutral";
  if (s === "unlocked") return "pass";
  if (STATUS_NEGATION_RE.test(s) || STATUS_ZERO_COUNT_RE.test(s)) return "danger";
  if (STATUS_PASS_RE.test(s)) return "pass";
  if (STATUS_INFO_RE.test(s)) return "info";
  return "neutral";
}

export function syncAllViewerThemes(theme) {
  document.querySelectorAll("bomcad-viewer").forEach((el) => {
    el.setAttribute("theme", theme === "dark" ? "dark" : "light");
  });
}
