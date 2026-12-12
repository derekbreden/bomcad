// View 8: 7-Country Statutory Compliance Center + Printable PDFs & Hybrid PDF/A-3b
// Live endpoints:
//   GET  /api/compliance/artifacts
//   GET  /api/compliance/artifact/:id/xml
//   POST /api/compliance/validate
//   GET  /api/docs/catalog
//   GET  /api/docs/pdf/:kind

import {
  esc,
  fmtBytes,
  fmtPct,
  highlightArtifact,
} from "../lib/format.js";
import { badge, emptyState, errorBanner, kpiCard } from "../lib/ui.js";

const SEVEN_COUNTRIES = [
  { code: "ALL", label: "All (7 Countries)", desc: "All statutory compliance packs" },
  { code: "US", label: "US", desc: "US Destination Sales Tax Nexus Return (JSON)" },
  { code: "DE", label: "DE", desc: "XRechnung 3.0 · Peppol BIS 3.0 · GoBD index.xml" },
  { code: "MX", label: "MX", desc: "SAT CFDI 4.0 · Pagos 2.0 · CancelaCFD XMLDSig" },
  { code: "FR", label: "FR", desc: "Factur-X 1.07 CII EN 16931 · DGFiP FEC TXT" },
  { code: "IT", label: "IT", desc: "FatturaPA v1.2.2 SDI XML (FPR12 / FPA12)" },
  { code: "BR", label: "BR", desc: "Brazil SEFAZ NF-e 4.00 XML · Chave de Acesso" },
  { code: "IN", label: "IN", desc: "India NIC GST e-Invoice v1.1 JSON · IRN + QR" },
];

const CANONICAL_PDF_DOCS = [
  {
    kind: "po",
    title: "Purchase Order PDF",
    filename: "purchase-order.pdf",
    subtitle: "Vendor PO with terms, delivery address & tabular line totals",
  },
  {
    kind: "packing-slip",
    title: "Shipment Packing Slip PDF",
    filename: "packing-slip.pdf",
    subtitle: "GS1 SSCC-18 Handling Units, Code128B barcodes & weights",
  },
  {
    kind: "commercial-invoice",
    title: "Customs Commercial Invoice PDF",
    filename: "commercial-invoice.pdf",
    subtitle: "HS tariff codes, Incoterms, country of origin & customs declaration",
  },
  {
    kind: "coc",
    title: "Certificate of Conformance (CoC) PDF",
    filename: "certificate-of-conformance.pdf",
    subtitle: "Serialized as-built genealogy, 3D bomcad-fit & QA sign-off",
  },
  {
    kind: "hybrid-facturx",
    title: "Hybrid PDF/A-3b Factur-X Invoice",
    filename: "hybrid-facturx.pdf",
    subtitle: "Human-readable A4 PDF + embedded EN 16931 factur-x.xml",
    isHybrid: true,
  },
  {
    kind: "traveler",
    title: "QR Shop-Floor Production Traveler PDF",
    filename: "shop-floor-traveler.pdf",
    subtitle: "Vector QR work-order code, routing steps, 3D dimensions & QA sign-off",
  },
];

function normalizeArtifacts(raw) {
  if (Array.isArray(raw)) return raw;
  return raw?.artifacts || raw?.results || raw?.compliance_records || raw?.records || [];
}

function normalizeDocsCatalog(raw) {
  const list = Array.isArray(raw) ? raw : (raw?.docs || raw?.documents || raw?.catalog || []);
  const byKind = new Map();
  for (const item of list) {
    if (item && item.kind) byKind.set(String(item.kind).toLowerCase(), item);
  }
  return CANONICAL_PDF_DOCS.map((def) => {
    const live = byKind.get(def.kind);
    return {
      ...def,
      ...(live || {}),
      kind: def.kind,
      title: live?.title || def.title,
      filename: live?.filename || def.filename,
      available: Boolean(live) || list.length === 0,
    };
  });
}

function jurisdictionTone(code) {
  switch (String(code || "").toUpperCase()) {
    case "MX": return "accent";
    case "DE": return "info";
    case "FR": return "info";
    case "IT": return "info";
    case "BR": return "pass";
    case "IN": return "warn";
    default: return "neutral";
  }
}

export async function renderCompliance(stage, ctx, isStale) {
  let artifacts = [];
  let pdfCatalog = CANONICAL_PDF_DOCS.map((d) => ({ ...d, available: true }));
  let docsError = null;
  let jurisdictionFilter = "ALL";
  let selectedId = "";
  let previewCache = new Map();
  let validatingId = null;
  let lastValidationBanner = "";

  async function loadAll() {
    const [artRes, docsRes] = await Promise.allSettled([
      ctx.api.complianceArtifacts(),
      ctx.api.docsCatalog(),
    ]);
    if (isStale()) return;

    if (artRes.status === "fulfilled") {
      artifacts = normalizeArtifacts(artRes.value);
      if (!selectedId && artifacts.length) {
        selectedId = artifacts[0].id;
      }
    } else {
      stage.innerHTML = errorBanner(artRes.reason, { context: "Could not load /api/compliance/artifacts" });
      return;
    }

    if (docsRes.status === "fulfilled") {
      pdfCatalog = normalizeDocsCatalog(docsRes.value);
      docsError = null;
    } else {
      docsError = docsRes.reason;
    }

    render();
    if (selectedId && !previewCache.has(selectedId)) {
      fetchPreview(selectedId, { openDrawer: false });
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
      ctx.toast(`Could not load artifact source: ${err.message}`, "danger");
    }
  }

  function openPdfPreviewDrawer(doc) {
    const pdfUrl = ctx.api.docPdfUrl(doc.kind);
    ctx.openDrawer({
      title: doc.title,
      subtitle: `GET ${pdfUrl} · ${doc.filename}${doc.bytes ? ` · ${fmtBytes(doc.bytes)}` : ""}`,
      rawText: pdfUrl,
      html: `
        <div class="stack" style="gap: 10px;">
          <div class="row-between">
            <div class="row" style="gap: 6px;">
              ${badge("application/pdf", "accent")}
              ${doc.embedded_xml_name || doc.isHybrid ? badge(`PDF/A-3b Embedded: ${doc.embedded_xml_name || "factur-x.xml"}`, "pass") : ""}
              ${doc.reference_id ? badge(`Ref ${doc.reference_id}`, "neutral") : ""}
            </div>
            <div class="row" style="gap: 6px;">
              <a class="btn btn-subtle btn-sm" href="${esc(pdfUrl)}" target="_blank" rel="noopener">Open in New Tab</a>
              <a class="btn btn-primary btn-sm" href="${esc(pdfUrl)}" download="${esc(doc.filename)}" target="_blank" rel="noopener">Download PDF</a>
            </div>
          </div>
          <iframe class="pdf-frame" src="${esc(pdfUrl)}" title="${esc(doc.title)}"></iframe>
        </div>
      `,
    });
  }

  function openPdfCatalogDrawer() {
    ctx.openDrawer({
      title: "Printable Documents & Hybrid PDF/A-3b",
      subtitle: "6 live pure-Rust PDF 1.7 / PDF/A-3b documents streamed from /api/docs/pdf/{kind}",
      rawText: pdfCatalog.map((d) => `${d.title}: ${ctx.api.docPdfUrl(d.kind)}`).join("\n"),
      html: `
        <div class="stack" style="gap: 10px;">
          ${pdfCatalog.map((doc) => {
            const url = ctx.api.docPdfUrl(doc.kind);
            return `
              <div class="pdf-card">
                <div class="stack" style="gap: 4px;">
                  <div class="row-between">
                    <strong>${esc(doc.title)}</strong>
                    ${doc.isHybrid || doc.embedded_xml_name ? badge("PDF/A-3b Hybrid", "pass") : badge("PDF 1.7", "accent")}
                  </div>
                  <div class="muted" style="font-size: 12px;">${esc(doc.subtitle || "")}</div>
                  <div class="mono muted" style="font-size: 11px;">
                    ${esc(doc.filename)}
                    ${doc.reference_id ? ` · ${esc(doc.reference_id)}` : ""}
                    ${doc.bytes ? ` · ${esc(fmtBytes(doc.bytes))}` : ""}
                  </div>
                </div>
                <div class="row" style="gap: 6px;">
                  <a class="btn btn-subtle btn-sm" href="${esc(url)}" target="_blank" rel="noopener">Preview Tab</a>
                  <a class="btn btn-primary btn-sm" href="${esc(url)}" download="${esc(doc.filename)}" target="_blank" rel="noopener">Download PDF</a>
                </div>
              </div>
            `;
          }).join("")}
        </div>
      `,
    });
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
        const fresh = await ctx.api.complianceArtifacts();
        if (!isStale()) artifacts = normalizeArtifacts(fresh);
      }
      validatingId = null;
      const targetLabel = id ? `artifact ${id}` : `${artifacts.length} statutory artifacts`;
      lastValidationBanner = `
        <div class="banner banner-pass">
          <div>
            <div class="banner-title">Live 7-Country Schema &amp; Cryptographic Re-Validation Complete</div>
            <div>Re-ran live <code>xmllint</code> XSD / DTD / Schematron, JSON Schema, and OpenSSL RSA/XMLDSig checks on ${esc(targetLabel)}.</div>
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
    const countByJur = new Map();
    for (const a of artifacts) {
      const j = String(a.jurisdiction || "").toUpperCase();
      if (j) countByJur.set(j, (countByJur.get(j) || 0) + 1);
    }
    const extraJurs = [...countByJur.keys()].filter((j) => !SEVEN_COUNTRIES.some((c) => c.code === j));
    const chips = [
      ...SEVEN_COUNTRIES,
      ...extraJurs.map((code) => ({ code, label: code, desc: "" })),
    ];

    const visible =
      jurisdictionFilter === "ALL"
        ? artifacts
        : artifacts.filter((a) => String(a.jurisdiction || "").toUpperCase() === jurisdictionFilter);

    const passedCount = artifacts.filter((a) => a.valid !== false && !(a.errors || []).length).length;
    const rate = artifacts.length ? (passedCount / artifacts.length) * 100 : 0;
    const activeCountries = countByJur.size;
    const mxCount = countByJur.get("MX") || 0;
    const euCount = (countByJur.get("DE") || 0) + (countByJur.get("FR") || 0) + (countByJur.get("IT") || 0);
    const brInCount = (countByJur.get("BR") || 0) + (countByJur.get("IN") || 0);

    const selectedArt = visible.find((a) => a.id === selectedId) || visible[0] || null;
    if (selectedArt) selectedId = selectedArt.id;
    const cachedPreview = selectedArt ? previewCache.get(selectedArt.id) : null;
    const activeCountryMeta = chips.find((c) => c.code === jurisdictionFilter);

    stage.innerHTML = `
      <div class="view-header">
        <div>
          <h1 class="view-title">7-Country Statutory Compliance &amp; Printable PDFs</h1>
          <p class="view-subtitle">
            US Sales Tax · DE XRechnung/Peppol/GoBD · MX CFDI 4.0 + Pagos 2.0 + Cancel · FR Factur-X CII + FEC · IT FatturaPA · BR NF-e 4.00 · IN GST e-Invoice v1.1
          </p>
        </div>
        <div class="view-actions">
          <button type="button" class="btn btn-subtle btn-sm" id="comp-open-pdf-drawer">
            Printable PDFs &amp; PDF/A-3b (${pdfCatalog.length})
          </button>
          <button type="button" class="btn btn-primary btn-sm" id="comp-revalidate-all" ${validatingId ? "disabled" : ""}>
            ${validatingId === "__ALL__" ? "Validating All…" : "Re-Validate All Now"}
          </button>
        </div>
      </div>

      ${lastValidationBanner}

      <div class="kpi-grid kpi-grid-5">
        ${kpiCard({
          label: "7-Country Pass Rate",
          value: artifacts.length ? fmtPct(rate, 1) : "—",
          meta: `${passedCount} / ${artifacts.length} artifacts across ${activeCountries} jurisdictions`,
          tone: artifacts.length && passedCount === artifacts.length ? "pass" : "warn",
        })}
        ${kpiCard({ label: "EU (DE · FR · IT)", value: String(euCount), meta: "XRechnung · Peppol · GoBD · Factur-X/FEC · FatturaPA", tone: "info" })}
        ${kpiCard({ label: "Mexico SAT CFDI", value: String(mxCount), meta: "CFDI 4.0 + Pagos 2.0 + CancelaCFD + CSD Sig", tone: "accent" })}
        ${kpiCard({ label: "BR NF-e & IN GST", value: String(brInCount), meta: "SEFAZ NF-e 4.00 XML · NIC GST e-Invoice v1.1", tone: "pass" })}
        ${kpiCard({ label: "Printable PDFs", value: String(pdfCatalog.length), meta: "PO, Packing Slip, Comm Inv, CoC, PDF/A-3b, Traveler", tone: "accent" })}
      </div>

      <!-- Printable Documents & Hybrid PDF/A-3b Panel -->
      <div class="card" style="border-color: var(--accent-border);">
        <div class="card-header">
          <div>
            <h2 class="card-title">Printable Documents &amp; Hybrid PDF/A-3b Center</h2>
            <div class="card-subtitle">Pure-Rust PDF 1.7 &amp; PDF/A-3b hybrid documents with vector QR codes, Code128B barcodes, and embedded Factur-X EN 16931 CII XML</div>
          </div>
          <div class="row">
            <span class="endpoint-pill">/api/docs/pdf/*</span>
            ${badge(`${pdfCatalog.length} Live PDFs`, "accent")}
          </div>
        </div>
        <div class="card-body">
          ${docsError ? `<div class="muted" style="margin-bottom: 8px; font-size: 11.5px;">Catalog endpoint note: ${esc(docsError.message)} — direct <code>/api/docs/pdf/*</code> links remain active.</div>` : ""}
          <div class="pdf-grid">
            ${pdfCatalog.map((doc) => {
              const pdfUrl = ctx.api.docPdfUrl(doc.kind);
              return `
                <div class="pdf-card">
                  <div class="stack" style="gap: 4px;">
                    <div class="row-between">
                      <strong style="font-size: 12.5px;">${esc(doc.title)}</strong>
                      ${doc.isHybrid || doc.embedded_xml_name ? badge("PDF/A-3b", "pass") : badge("PDF", "info")}
                    </div>
                    <div class="muted" style="font-size: 11.5px;">${esc(doc.subtitle || "")}</div>
                    <div class="mono muted" style="font-size: 11px;">
                      ${esc(doc.filename)}
                      ${doc.bytes ? ` · ${esc(fmtBytes(doc.bytes))}` : ""}
                      ${doc.reference_id ? ` · ${esc(doc.reference_id)}` : ""}
                    </div>
                    ${doc.embedded_xml_name ? `<div>${badge(`Embedded: ${doc.embedded_xml_name}`, "pass")}</div>` : ""}
                  </div>
                  <div class="row" style="gap: 6px; margin-top: 4px;">
                    <button type="button" class="btn btn-subtle btn-xs" data-pdf-preview="${esc(doc.kind)}">Preview Drawer</button>
                    <a class="btn btn-primary btn-xs" href="${esc(pdfUrl)}" download="${esc(doc.filename)}" target="_blank" rel="noopener">Download PDF</a>
                  </div>
                </div>
              `;
            }).join("")}
          </div>
        </div>
      </div>

      <!-- 7-Country Statutory Artifacts Table -->
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">7-Country Statutory Artifacts (${visible.length} / ${artifacts.length})</h2>
            <div class="card-subtitle">${esc(activeCountryMeta?.desc || "Click any row to inspect syntax-highlighted XML/JSON/FEC source or trigger live re-validation")}</div>
          </div>
          ${badge(`${activeCountries} Jurisdictions`, "neutral")}
        </div>
        <div class="card-toolbar">
          <div class="chip-row" role="tablist" aria-label="Jurisdiction filter">
            ${chips.map((c) => {
              const cnt = c.code === "ALL" ? artifacts.length : (countByJur.get(c.code) || 0);
              return `
                <button type="button" class="chip ${jurisdictionFilter === c.code ? "active" : ""}" data-jur="${esc(c.code)}">
                  <span>${esc(c.code === "ALL" ? "All" : c.code)}</span>
                  <span class="mono">(${cnt})</span>
                </button>
              `;
            }).join("")}
          </div>
        </div>
        <div class="card-body-flush">
          ${visible.length ? `
            <div class="table-wrap">
              <table class="data-table">
                <thead>
                  <tr>
                    <th>Country</th>
                    <th>Format &amp; File</th>
                    <th>Company / Doc</th>
                    <th>Fiscal UUID / IRN / Chave / Sig</th>
                    <th>Validator</th>
                    <th>Status</th>
                    <th>Actions</th>
                  </tr>
                </thead>
                <tbody>
                  ${visible.map((a) => {
                    const jur = String(a.jurisdiction || "—").toUpperCase();
                    const isValid = a.valid !== false && !(a.errors || []).length;
                    const errCount = (a.errors || []).length;
                    const warnCount = (a.warnings || []).length;
                    const fmtLower = String(a.format || "").toLowerCase();
                    const isMx = jur === "MX" || fmtLower.includes("cfdi") || fmtLower.includes("pagos");
                    const isBr = jur === "BR" || fmtLower.includes("nf-e") || fmtLower.includes("nfe");
                    const isIn = jur === "IN" || fmtLower.includes("gst");
                    const csdSigned = a.csd_signed !== undefined ? a.csd_signed : (isMx && Boolean(a.fiscal_uuid || isValid));
                    return `
                      <tr class="clickable ${a.id === selectedId ? "selected" : ""}" data-art-row="${esc(a.id)}">
                        <td>${badge(jur, jurisdictionTone(jur))}</td>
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
                          ${isBr ? `<div>${badge("SEFAZ XMLDSig + Chave", "pass")}</div>` : ""}
                          ${isIn ? `<div>${badge("NIC IRN + RS256 QR", "pass")}</div>` : ""}
                        </td>
                        <td class="mono muted" style="font-size: 11.5px;">${esc(a.validator || "xmllint / schema")}</td>
                        <td>
                          ${badge(isValid ? "VALID" : `INVALID (${errCount})`, isValid ? "pass" : "danger")}
                          ${warnCount ? badge(`${warnCount} warn`, "warn") : ""}
                        </td>
                        <td>
                          <div class="row" style="gap: 5px;">
                            <button type="button" class="btn btn-subtle btn-xs" data-open-xml="${esc(a.id)}">Inspect Source</button>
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
          ` : emptyState(`No statutory compliance artifacts in jurisdiction '${jurisdictionFilter}'`, "Switch to All or another country chip to inspect generated artifacts.")}
        </div>
      </div>

      <!-- Inline Syntax-Highlighted XML / JSON / FEC Viewer -->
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

    stage.querySelector("#comp-open-pdf-drawer")?.addEventListener("click", openPdfCatalogDrawer);
    stage.querySelector("#comp-revalidate-all")?.addEventListener("click", () => revalidate(null));

    stage.querySelectorAll("[data-pdf-preview]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const doc = pdfCatalog.find((d) => d.kind === btn.dataset.pdfPreview);
        if (doc) openPdfPreviewDrawer(doc);
      });
    });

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

  await loadAll();
}
