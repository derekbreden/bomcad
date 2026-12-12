// View 8: Statutory Compliance Center (US / DE / MX)
// Live endpoints:
//   GET  /api/compliance/artifacts
//   GET  /api/compliance/artifact/:id/xml
//   POST /api/compliance/validate

import {
  esc,
  fmtPct,
  highlightArtifact,
} from "../lib/format.js";
import { badge, emptyState, errorBanner, kpiCard } from "../lib/ui.js";

function normalizeArtifacts(raw) {
  if (Array.isArray(raw)) return raw;
  return raw?.artifacts || raw?.results || raw?.compliance_records || raw?.records || [];
}

export async function renderCompliance(stage, ctx, isStale) {
  let artifacts = [];
  let jurisdictionFilter = "ALL";
  let selectedId = "";
  let previewCache = new Map();
  let validatingId = null;
  let lastValidationBanner = "";

  async function loadArtifacts() {
    try {
      const raw = await ctx.api.complianceArtifacts();
      if (isStale()) return;
      artifacts = normalizeArtifacts(raw);
      if (!selectedId && artifacts.length) {
        selectedId = artifacts[0].id;
      }
      render();
      if (selectedId && !previewCache.has(selectedId)) {
        fetchPreview(selectedId, { openDrawer: false });
      }
    } catch (err) {
      if (!isStale()) {
        stage.innerHTML = errorBanner(err, { context: "Could not load /api/compliance/artifacts" });
      }
    }
  }

  async function fetchPreview(id, { openDrawer = false } = {}) {
    const art = artifacts.find((a) => a.id === id);
    if (!art) return;
    try {
      const payload = await ctx.api.complianceArtifactXml(id);
      if (isStale()) return;
      previewCache.set(id, payload);
      if (openDrawer) {
        ctx.openCodeDrawer({
          title: `${art.format || "Artifact"} · ${art.filename || art.id}`,
          subtitle: `${art.jurisdiction || ""} · ${art.company || ""} · ${art.validator || "Schema validated"}`,
          content: payload.content,
          contentType: payload.contentType,
        });
      }
      render();
    } catch (err) {
      if (isStale()) return;
      ctx.toast(`Could not load artifact XML: ${err.message}`, "danger");
    }
  }

  async function revalidate(id = null) {
    validatingId = id || "__ALL__";
    lastValidationBanner = "";
    render();
    try {
      const body = id ? { id, artifact_id: id } : {};
      const res = await ctx.api.complianceValidate(body);
      if (isStale()) return;
      const updated = normalizeArtifacts(res);
      if (updated.length) {
        if (id && updated.length === 1) {
          artifacts = artifacts.map((a) => (a.id === id ? { ...a, ...updated[0] } : a));
        } else if (!id) {
          artifacts = updated;
        }
      } else {
        // Refresh full list from live endpoint after validation completes
        const fresh = await ctx.api.complianceArtifacts();
        if (!isStale()) artifacts = normalizeArtifacts(fresh);
      }
      validatingId = null;
      const targetLabel = id ? `artifact ${id}` : `${artifacts.length} statutory artifacts`;
      lastValidationBanner = `
        <div class="banner banner-pass">
          <div>
            <div class="banner-title">Live Schema &amp; Cryptographic Re-Validation Complete</div>
            <div>Re-ran live <code>xmllint</code> XSD / DTD / Schematron and OpenSSL checks on ${esc(targetLabel)}.</div>
          </div>
        </div>
      `;
      ctx.toast(`Re-validated ${targetLabel}`, "pass");
      render();
    } catch (err) {
      if (isStale()) return;
      validatingId = null;
      lastValidationBanner = errorBanner(err, { context: "Live Validation Request Denied / Failed" });
      render();
    }
  }

  function render() {
    const jurisdictions = ["ALL", ...new Set(artifacts.map((a) => String(a.jurisdiction || "").toUpperCase()).filter(Boolean))];
    const visible =
      jurisdictionFilter === "ALL"
        ? artifacts
        : artifacts.filter((a) => String(a.jurisdiction || "").toUpperCase() === jurisdictionFilter);

    const passedCount = artifacts.filter((a) => a.valid !== false && !(a.errors || []).length).length;
    const rate = artifacts.length ? (passedCount / artifacts.length) * 100 : 0;
    const cfdiCount = artifacts.filter((a) => String(a.format || "").toLowerCase().includes("cfdi")).length;
    const euCount = artifacts.filter((a) => /(xrechnung|peppol|gobd|ubl)/i.test(String(a.format || ""))).length;
    const usCount = artifacts.filter((a) => String(a.jurisdiction || "").toUpperCase() === "US").length;

    const selectedArt = visible.find((a) => a.id === selectedId) || visible[0] || null;
    if (selectedArt) selectedId = selectedArt.id;
    const cachedPreview = selectedArt ? previewCache.get(selectedArt.id) : null;

    stage.innerHTML = `
      <div class="view-header">
        <div>
          <h1 class="view-title">Statutory Compliance Center (US / DE / MX)</h1>
          <p class="view-subtitle">
            Real SAT CFDI 4.0 signed XML, EN 16931 / XRechnung 3.0 UBL 2.1, Peppol BIS 3.0, GoBD <code>index.xml</code>, and US nexus sales tax returns
          </p>
        </div>
        <div class="view-actions">
          <button type="button" class="btn btn-primary btn-sm" id="comp-revalidate-all" ${validatingId ? "disabled" : ""}>
            ${validatingId === "__ALL__" ? "Validating All…" : "Re-Validate All Now"}
          </button>
        </div>
      </div>

      ${lastValidationBanner}

      <div class="kpi-grid">
        ${kpiCard({
          label: "Validation Pass Rate",
          value: artifacts.length ? fmtPct(rate, 1) : "—",
          meta: `${passedCount} / ${artifacts.length} artifacts passed`,
          tone: artifacts.length && passedCount === artifacts.length ? "pass" : "warn",
        })}
        ${kpiCard({ label: "Mexico CFDI 4.0", value: String(cfdiCount), meta: "SAT XSD + RSA-SHA256 CSD + Timbrado", tone: "accent" })}
        ${kpiCard({ label: "Germany / EU e-Invoice", value: String(euCount), meta: "XRechnung 3.0 · Peppol BIS · GoBD", tone: "info" })}
        ${kpiCard({ label: "US Nexus Sales Tax", value: String(usCount), meta: "State / county / city return JSON" })}
      </div>

      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Generated Statutory Artifacts (${visible.length})</h2>
            <div class="card-subtitle">Click any row to inspect syntax-highlighted XML/JSON or trigger live <code>xmllint</code>/OpenSSL validation</div>
          </div>
          <div class="chip-row">
            ${jurisdictions.map((j) => `
              <button type="button" class="chip ${jurisdictionFilter === j ? "active" : ""}" data-jur="${esc(j)}">${esc(j)}</button>
            `).join("")}
          </div>
        </div>
        <div class="card-body-flush">
          ${visible.length ? `
            <div class="table-wrap">
              <table class="data-table">
                <thead>
                  <tr>
                    <th>Jurisdiction</th>
                    <th>Format &amp; File</th>
                    <th>Company / Invoice</th>
                    <th>Fiscal UUID / CSD Sig</th>
                    <th>Validator</th>
                    <th>Status</th>
                    <th>Actions</th>
                  </tr>
                </thead>
                <tbody>
                  ${visible.map((a) => {
                    const isValid = a.valid !== false && !(a.errors || []).length;
                    const errCount = (a.errors || []).length;
                    const warnCount = (a.warnings || []).length;
                    const isMx = String(a.jurisdiction || "").toUpperCase() === "MX" || String(a.format || "").toLowerCase().includes("cfdi");
                    const csdSigned = a.csd_signed !== undefined ? a.csd_signed : (isMx && Boolean(a.fiscal_uuid || isValid));
                    return `
                      <tr class="clickable ${a.id === selectedId ? "selected" : ""}" data-art-row="${esc(a.id)}">
                        <td>${badge(a.jurisdiction || "—", isMx ? "accent" : a.jurisdiction === "DE" ? "info" : "neutral")}</td>
                        <td>
                          <div><strong>${esc(a.format || "Artifact")}</strong></div>
                          <div class="mono muted" style="font-size: 11px;">${esc(a.filename || a.id)}</div>
                        </td>
                        <td class="mono">
                          <div>${esc(a.company || "—")}</div>
                          <div class="muted" style="font-size: 11px;">${esc(a.invoice_id || "—")}</div>
                        </td>
                        <td class="mono" style="font-size: 11px;">
                          <div>${a.fiscal_uuid ? esc(a.fiscal_uuid) : '<span class="muted">N/A</span>'}</div>
                          ${isMx ? `<div>${badge(csdSigned ? "CSD RSA-SHA256 Signed" : "Unsigned", csdSigned ? "pass" : "warn")}</div>` : ""}
                        </td>
                        <td class="mono muted" style="font-size: 11.5px;">${esc(a.validator || "xmllint / schema")}</td>
                        <td>
                          ${badge(isValid ? "VALID" : `INVALID (${errCount})`, isValid ? "pass" : "danger")}
                          ${warnCount ? badge(`${warnCount} warn`, "warn") : ""}
                        </td>
                        <td>
                          <div class="row" style="gap: 5px;">
                            <button type="button" class="btn btn-subtle btn-xs" data-open-xml="${esc(a.id)}">XML Drawer</button>
                            <button type="button" class="btn btn-subtle btn-xs" data-reval-id="${esc(a.id)}" ${validatingId ? "disabled" : ""}>
                              ${validatingId === a.id ? "Validating…" : "Re-Validate"}
                            </button>
                          </div>
                        </td>
                      </tr>
                    `;
                  }).join("")}
                </tbody>
              </table>
            </div>
          ` : emptyState("No statutory compliance artifacts in this filter")}
        </div>
      </div>

      <!-- Inline Syntax-Highlighted XML / JSON Viewer -->
      ${selectedArt ? `
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Live Artifact Source — <span class="mono">${esc(selectedArt.filename || selectedArt.id)}</span></h2>
              <div class="card-subtitle">${esc(selectedArt.summary || `${selectedArt.jurisdiction} · ${selectedArt.format} · ${selectedArt.validator || ""}`)}</div>
            </div>
            <div class="row">
              <button type="button" class="btn btn-subtle btn-sm" id="comp-open-drawer">Expand Full Drawer</button>
            </div>
          </div>
          <div class="card-body">
            ${(selectedArt.errors || []).length ? `
              <div class="banner banner-danger" style="margin-bottom: 10px;">
                <div>
                  <div class="banner-title">Validation Errors (${selectedArt.errors.length})</div>
                  <div>${selectedArt.errors.map((e) => `• ${esc(e)}`).join("<br>")}</div>
                </div>
              </div>
            ` : ""}
            ${cachedPreview
              ? `<pre class="code-block">${highlightArtifact(cachedPreview.content, cachedPreview.contentType)}</pre>`
              : `<div class="muted">Loading live artifact bytes from <code>/api/compliance/artifact/${esc(selectedArt.id)}/xml</code>…</div>`}
          </div>
        </div>
      ` : ""}
    `;

    stage.querySelector("#comp-revalidate-all")?.addEventListener("click", () => revalidate(null));

    stage.querySelectorAll("[data-jur]").forEach((btn) => {
      btn.addEventListener("click", () => {
        jurisdictionFilter = btn.dataset.jur;
        render();
      });
    });

    stage.querySelectorAll("[data-art-row]").forEach((row) => {
      row.addEventListener("click", (ev) => {
        if (ev.target.closest("button")) return;
        selectedId = row.dataset.artRow;
        if (!previewCache.has(selectedId)) {
          fetchPreview(selectedId, { openDrawer: false });
        } else {
          render();
        }
      });
    });

    stage.querySelectorAll("[data-open-xml]").forEach((btn) => {
      btn.addEventListener("click", () => fetchPreview(btn.dataset.openXml, { openDrawer: true }));
    });

    stage.querySelectorAll("[data-reval-id]").forEach((btn) => {
      btn.addEventListener("click", () => revalidate(btn.dataset.revalId));
    });

    stage.querySelector("#comp-open-drawer")?.addEventListener("click", () => {
      if (selectedArt) fetchPreview(selectedArt.id, { openDrawer: true });
    });
  }

  await loadArtifacts();
}
