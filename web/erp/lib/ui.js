// Reusable UI component builders for BOMCAD ERP Workbench.

import { esc, resolveMeshUrl } from "./format.js";

export function badge(label, tone = "neutral") {
  return `<span class="badge badge-${tone}">${esc(label)}</span>`;
}

export function kpiCard({ label, value, meta = "", tone = "", badgeText = "", badgeTone = "neutral" }) {
  const toneClass = tone ? ` tone-${tone}` : "";
  const badgeHtml = badgeText ? badge(badgeText, badgeTone) : "";
  return `
    <div class="kpi-card${toneClass}">
      <div class="kpi-label"><span>${esc(label)}</span>${badgeHtml}</div>
      <div class="kpi-value">${esc(value)}</div>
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
    return banner({
      tone: "danger",
      title: `RBAC Authorization Denied (HTTP ${err.status || 403}) — Role: ${err.role || "unknown"}`,
      message: `${err.message}. Switch the RBAC Role in the top header (e.g. Admin, Engineer, Planner, Accountant) to retry.`,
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

export function statusTone(status) {
  const s = String(status || "").toLowerCase();
  if (/(verified|pass|valid|balanced|reconciled|clean|complete|closed|approved|executed|implemented|in_service|commissioned|operational|unlocked|green|fits|shipped|packed|picked|local_stock|drop_in|keep|use_as_is|ok)/.test(s)) {
    return "pass";
  }
  if (/(blocked|clash|error|critical|fail|invalid|shortage|past_due|scrap|cancel|rejected|unbalanced|non_interchangeable|overload|breakdown|red|cuts|ncr|decommissioned)/.test(s)) {
    return "danger";
  }
  if (/(warn|expedite|defer|provisional|pending|quarantine|rework|adapter|partial|draft|in_transit|split|intercompany|amber|paused|tight|loose|high|waiting|scheduled_pm|urgent)/.test(s)) {
    return "warn";
  }
  if (/(frozen|engineered|released|active|open|in_progress|running|queued|make|buy|transfer|info|picking|preventive|calibration)/.test(s)) {
    return "info";
  }
  return "neutral";
}

export function syncAllViewerThemes(theme) {
  document.querySelectorAll("bomcad-viewer").forEach((el) => {
    el.setAttribute("theme", theme === "dark" ? "dark" : "light");
  });
}
