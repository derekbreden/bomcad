// View 9: As-Built 3D Field Digital Twin & ECO-Aware 3D-Pick Spare-Parts Quoter
// Live endpoints: GET /api/field/assets + POST /api/field/pick-spare

import {
  esc,
  fmtDate,
  fmtEnum,
  fmtMoney,
  fmtQty,
  resolveMeshUrl,
} from "../lib/format.js";
import {
  badge,
  banner,
  bindViewerTelemetry,
  emptyState,
  errorBanner,
  statusTone,
  viewerHostHtml,
} from "../lib/ui.js";

function flattenAsBuiltTree(nodes, depth = 0, out = []) {
  for (const node of nodes || []) {
    out.push({ node, depth });
    if (Array.isArray(node.children) && node.children.length) {
      flattenAsBuiltTree(node.children, depth + 1, out);
    }
  }
  return out;
}

function assetMeshUrl(asset) {
  return resolveMeshUrl(asset?.mesh_url || asset?.assembly_3d_path || "");
}

export async function renderField(stage, ctx, isStale) {
  let rawAssets;
  try {
    rawAssets = await ctx.api.fieldAssets();
  } catch (err) {
    if (!isStale()) {
      stage.innerHTML = errorBanner(err, { context: "Could not load /api/field/assets" });
    }
    return;
  }
  if (isStale()) return;

  const rawList = Array.isArray(rawAssets) ? rawAssets : (rawAssets?.assets || rawAssets?.field_assets || []);
  const assets = rawList.map((item) =>
    item && item.asset ? { ...item.asset, mesh_url: item.mesh_url || item.asset.mesh_url } : item,
  );
  if (!assets.length) {
    stage.innerHTML = emptyState("No shipped Field Digital Twin assets found", "Shipped serialized InstalledAssets will appear here.");
    return;
  }

  // Prefer the 12-year-old showcase asset VT-MCR-2014-0042 when present
  let selectedAssetIdx = Math.max(
    0,
    assets.findIndex((a) => String(a.serial_no || "").includes("2014") || String(a.serial_no || "") === "VT-MCR-2014-0042"),
  );
  let lastPickedSolid = "";
  let resolution = null;
  let pickError = null;
  let pickBusy = false;
  let mountedMesh = "";

  const currentAsset = () => assets[selectedAssetIdx] || assets[0];

  function renderResolutionPanel() {
    if (pickError) {
      return errorBanner(pickError, { context: `3D Spare Resolution Failed for '${lastPickedSolid}'` });
    }
    if (pickBusy) {
      return banner({
        tone: "info",
        title: `Resolving 3D Pick '${lastPickedSolid}' through Historical ECO Supersessions…`,
        message: "Walking multi-hop ECO supersession map, accumulating required adapter kits, and pricing spare parts.",
      });
    }
    if (!resolution) {
      return `
        <div class="banner banner-info">
          <div>
            <div class="banner-title">Click any face in the 3D Digital Twin (Pick mode) or click an As-Built component below</div>
            <div>Triggers live <code>POST /api/field/pick-spare</code> to walk multi-hop ECO supersessions, identify required adapter kits, and build a priced spare-parts quote.</div>
          </div>
        </div>
      `;
    }

    const r = resolution;
    const hops = r.supersession_chain || r.hops || [];
    const kits = r.required_adapter_kits || [];
    const quote = r.quote || {};
    const quoteLines = quote.lines || [];
    const ccy = quote.currency || "USD";
    const ageYears = r.asset_age_days != null ? (Number(r.asset_age_days) / 365.25).toFixed(1) : null;

    return `
      <div class="card" style="border-color: ${r.requires_engineering_review ? "var(--danger-border)" : "var(--pass-border)"};">
        <div class="card-header">
          <div>
            <h2 class="card-title">
              ECO-Resolved Spare Parts Quote · Picked <code class="text-accent">${esc(r.picked_input || lastPickedSolid)}</code>
            </h2>
            <div class="card-subtitle">
              As-Built <strong class="mono">${esc(r.as_built_part)}</strong> → Current Buyable <strong class="mono text-pass">${esc(r.resolved_part)}</strong>
              ${ageYears ? ` · Asset Age ${ageYears} yrs` : ""}
              ${r.under_warranty !== undefined ? ` · ${r.under_warranty ? "Under Warranty" : "Out of Warranty"}` : ""}
            </div>
          </div>
          <div class="row">
            ${badge(`${hops.length}-Hop ECO Chain`, hops.length > 0 ? "accent" : "neutral")}
            ${kits.length ? badge(`${kits.length} Adapter Kit Required`, "warn") : badge("Drop-In Fit", "pass")}
            ${r.requires_engineering_review ? badge("Engineering Review Required", "danger") : ""}
          </div>
        </div>

        <div class="card-body stack">
          ${r.compatibility_summary ? `
            <div class="banner ${r.requires_engineering_review ? "banner-danger" : kits.length ? "banner-warn" : "banner-pass"}">
              <div>
                <div class="banner-title">Compatibility Analysis</div>
                <div>${esc(r.compatibility_summary)}</div>
              </div>
            </div>
          ` : ""}

          <!-- Multi-Hop ECO Supersession Chain -->
          <div>
            <div class="control-label" style="margin-bottom: 6px;">Multi-Hop ECO Supersession Chain</div>
            <div class="chain-flow">
              <div class="chain-node">
                <div class="muted" style="font-size: 10px;">AS-BUILT SHIPPED</div>
                <div class="mono"><strong>${esc(r.as_built_part)}</strong></div>
                <div class="muted" style="font-size: 10.5px;">Rev ${esc(r.matched_component?.revision || "—")}</div>
              </div>
              ${hops.map((hop, idx) => `
                <div class="chain-arrow">→</div>
                <div class="chain-node ${idx === hops.length - 1 ? "chain-current" : ""}">
                  <div class="row" style="gap: 4px; margin-bottom: 2px;">
                    <span class="mono" style="font-size: 10px; font-weight: 700;">${esc(hop.eco_id)}</span>
                    <span class="muted mono" style="font-size: 10px;">${esc(fmtDate(hop.effective_date))}</span>
                  </div>
                  <div class="mono"><strong>${esc(hop.new_part)}</strong></div>
                  <div style="margin-top: 3px;">${badge(fmtEnum(hop.interchangeability), statusTone(hop.interchangeability))}</div>
                </div>
              `).join("")}
            </div>
          </div>

          <!-- Required Adapter Kits -->
          ${kits.length ? `
            <div>
              <div class="control-label" style="margin-bottom: 6px;">Required Field Adapter / Retrofit Kits</div>
              <div class="stack" style="gap: 6px;">
                ${kits.map((kit) => `
                  <div class="banner banner-warn">
                    <div>
                      <div class="banner-title mono">Kit: ${esc(kit.resolved_kit_part)} ${kit.original_kit_part && kit.original_kit_part !== kit.resolved_kit_part ? `(superseded from ${esc(kit.original_kit_part)})` : ""}</div>
                      <div>Triggered by <strong class="mono">${esc(kit.triggered_by_eco)}</strong> (${esc(kit.from_part)} → ${esc(kit.to_part)}): ${esc(kit.notes)}</div>
                    </div>
                  </div>
                `).join("")}
              </div>
            </div>
          ` : ""}

          <!-- Priced Spare-Parts Quote Table -->
          <div>
            <div class="row-between" style="margin-bottom: 6px;">
              <span class="control-label">Priced Spare-Parts Quote (${esc(quote.quote_id || "LIVE")}) · Account ${esc(quote.revenue_account || "4200")}</span>
              <span class="mono">Max Lead Time: <strong>${esc(quote.max_lead_days ?? "—")} days</strong></span>
            </div>
            ${quoteLines.length ? `
              <div class="table-wrap">
                <table class="data-table">
                  <thead>
                    <tr>
                      <th>#</th>
                      <th>Part ID</th>
                      <th>Description</th>
                      <th>Role</th>
                      <th class="num">Qty</th>
                      <th class="num">Unit Price</th>
                      <th class="num">Extended</th>
                      <th class="num">Lead</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${quoteLines.map((l) => `
                      <tr>
                        <td class="mono muted">${esc(l.line_no)}</td>
                        <td class="mono"><strong>${esc(l.part_id)}</strong></td>
                        <td>${esc(l.description)}</td>
                        <td>${badge(fmtEnum(l.role), l.role === "required_adapter_kit" ? "warn" : "pass")}</td>
                        <td class="num mono">${esc(fmtQty(l.quantity, l.unit))}</td>
                        <td class="num mono">${esc(fmtMoney(l.unit_price, ccy))}</td>
                        <td class="num mono"><strong>${esc(fmtMoney(l.extended_price, ccy))}</strong></td>
                        <td class="num mono muted">${l.lead_days != null ? `${l.lead_days}d` : "—"}</td>
                      </tr>
                    `).join("")}
                    <tr class="row-total">
                      <td colspan="6">Quote Subtotal (GL ${esc(quote.revenue_account || "4200")} Spare Parts Revenue)</td>
                      <td class="num mono">${esc(fmtMoney(quote.subtotal, ccy))}</td>
                      <td class="num mono">${quote.max_lead_days != null ? `${quote.max_lead_days}d` : ""}</td>
                    </tr>
                  </tbody>
                </table>
              </div>
            ` : emptyState("No buyable spare quote lines generated")}
          </div>
        </div>
      </div>
    `;
  }

  function syncDynamicPanels() {
    const asset = currentAsset();
    const resHost = stage.querySelector("#field-resolution-host");
    if (resHost) resHost.innerHTML = renderResolutionPanel();

    const treeHost = stage.querySelector("#field-bom-tree");
    if (treeHost) {
      const flat = flattenAsBuiltTree(asset.as_built_bom);
      treeHost.innerHTML = flat.length
        ? flat
            .map(({ node, depth }) => {
              const primarySolid = node.solid_names?.[0] || node.part_id;
              const isSelected =
                lastPickedSolid &&
                (node.solid_names?.includes(lastPickedSolid) ||
                  node.part_id === lastPickedSolid ||
                  node.node_id === lastPickedSolid);
              return `
                <div class="tree-row ${isSelected ? "selected" : ""}" style="margin-left: ${depth * 14}px;" data-pick-solid="${esc(primarySolid)}">
                  <div style="min-width: 0;">
                    <div class="row" style="gap: 6px;">
                      <span class="mono"><strong>${esc(node.part_id)}</strong></span>
                      ${badge(`Rev ${node.revision}`, "neutral")}
                      ${node.is_wear_part ? badge("Wear Part", "warn") : ""}
                    </div>
                    <div style="font-size: 12px;">${esc(node.description)}</div>
                    <div class="mono muted" style="font-size: 10.5px;">
                      Solid: ${esc((node.solid_names || []).join(", ") || "—")}
                      ${node.lot_id ? ` · Lot ${esc(node.lot_id)}` : ""}
                      ${node.originally_shipped_part_id ? ` · Orig ${esc(node.originally_shipped_part_id)}` : ""}
                    </div>
                  </div>
                  <button type="button" class="btn btn-subtle btn-xs">Pick Spare</button>
                </div>
              `;
            })
            .join("")
        : emptyState("No as-built BOM nodes recorded");

      treeHost.querySelectorAll("[data-pick-solid]").forEach((row) => {
        row.addEventListener("click", () => {
          const target = row.dataset.pickSolid;
          const viewer = stage.querySelector("#field-viewer");
          if (viewer && target) {
            viewer.clear?.();
            viewer.highlight?.([target]);
            viewer.frame?.([target]);
          }
          runPickSpare(target);
        });
      });
    }

    // Update compact 1-line Asset metadata strip with clickable Quote Ready summary pill
    const metaHost = stage.querySelector("#field-asset-meta");
    if (metaHost) {
      const site = asset.site_location || {};
      const hops = resolution?.supersession_chain || resolution?.hops || [];
      const quote = resolution?.quote || {};
      const ccy = quote.currency || "USD";
      const quotePillHtml = pickBusy
        ? badge("Resolving ECO Quote…", "info")
        : resolution && quote.subtotal != null
          ? `<button type="button" class="field-quote-pill" id="field-jump-quote" title="Scroll to ECO-resolved spare parts quote">
               Quote Ready: ${esc(fmtMoney(quote.subtotal, ccy))} · ${hops.length}-Hop ECO ↓
             </button>`
          : "";
      metaHost.innerHTML = `
        <div class="row-between" style="gap: 10px;">
          <div class="row" style="gap: 6px;">
            <span class="mono" style="font-size: 13.5px; font-weight: 700;">${esc(asset.serial_no)}</span>
            ${badge(fmtEnum(asset.status), statusTone(asset.status))}
            ${badge(`${asset.part_id} Rev ${asset.revision}`, "neutral")}
            ${asset.git_commit ? badge(`Git ${String(asset.git_commit).slice(0, 8)}`, "info") : ""}
          </div>
          <div class="row" style="gap: 10px;">
            <span class="mono muted" style="font-size: 11.5px;">
              Shipped ${esc(fmtDate(asset.ship_date))} · ${esc([site.site_name, site.city, site.country_iso2].filter(Boolean).join(", "))}
            </span>
            ${quotePillHtml}
          </div>
        </div>
      `;
      metaHost.querySelector("#field-jump-quote")?.addEventListener("click", () => {
        stage.querySelector("#field-resolution-host")?.scrollIntoView?.({ behavior: "smooth", block: "start" });
      });
    }

    const histHost = stage.querySelector("#field-service-history");
    if (histHost) {
      const history = asset.service_history || [];
      const certs = asset.certificates || [];
      histHost.innerHTML = `
        <div class="grid-2">
          <div class="card">
            <div class="card-header">
              <h2 class="card-title">20-Year Field Service History (${history.length})</h2>
            </div>
            <div class="card-body-flush">
              ${history.length ? `
                <div class="table-wrap">
                  <table class="data-table">
                    <thead><tr><th>Date</th><th>Action</th><th>Technician</th><th>Part Change</th><th>Notes</th></tr></thead>
                    <tbody>
                      ${history.map((h) => `
                        <tr>
                          <td class="mono">${esc(fmtDate(h.service_date))}</td>
                          <td>${badge(fmtEnum(h.action), "info")}</td>
                          <td>${esc(h.technician)}</td>
                          <td class="mono">${h.old_part_id || h.new_part_id ? `${esc(h.old_part_id || "—")} → ${esc(h.new_part_id || "—")}` : "—"}</td>
                          <td>${esc(h.notes)}</td>
                        </tr>
                      `).join("")}
                    </tbody>
                  </table>
                </div>
              ` : emptyState("No historical field service records yet")}
            </div>
          </div>

          <div class="card">
            <div class="card-header">
              <h2 class="card-title">Frozen QA / FAT / ATEX Certificates (${certs.length})</h2>
            </div>
            <div class="card-body-flush">
              ${certs.length ? `
                <div class="table-wrap">
                  <table class="data-table">
                    <thead><tr><th>Cert ID</th><th>Type</th><th>Issued</th><th>Inspector</th><th>Result</th></tr></thead>
                    <tbody>
                      ${certs.map((c) => `
                        <tr>
                          <td class="mono"><strong>${esc(c.cert_id)}</strong></td>
                          <td>${esc(c.cert_type)}</td>
                          <td class="mono">${esc(fmtDate(c.issued_date))}</td>
                          <td>${esc(c.inspector)}</td>
                          <td>${badge(c.passed ? "PASSED" : "FAILED", c.passed ? "pass" : "danger")}</td>
                        </tr>
                      `).join("")}
                    </tbody>
                  </table>
                </div>
              ` : emptyState("No frozen certificates attached")}
            </div>
          </div>
        </div>
      `;
    }

    // Update 3D viewer mesh only if asset changed
    const mesh = assetMeshUrl(asset);
    const viewer = stage.querySelector("#field-viewer");
    const facts = stage.querySelector("#field-viewer-facts");
    if (viewer && mesh && mesh !== mountedMesh) {
      mountedMesh = mesh;
      if (facts) {
        facts.classList.remove("text-danger");
        facts.textContent = `Loading shipped 3D twin ${mesh}…`;
      }
      viewer.clear?.();
      viewer.setAttribute("src", mesh);
    }
  }

  let pickTicket = 0;
  async function runPickSpare(solidOrPart, { previewOnly = false } = {}) {
    const target = String(solidOrPart || "").trim();
    if (!target) return;
    const ticket = ++pickTicket;
    lastPickedSolid = target;
    pickBusy = true;
    pickError = null;
    syncDynamicPanels();

    try {
      const asset = currentAsset();
      const res = await ctx.api.fieldPickSpare({
        serial_no: asset.serial_no,
        picked_solid: target,
        preview_only: previewOnly,
      });
      if (isStale() || ticket !== pickTicket) return;
      resolution = res;
      pickBusy = false;
      syncDynamicPanels();
    } catch (err) {
      if (isStale() || ticket !== pickTicket) return;
      pickError = err;
      pickBusy = false;
      syncDynamicPanels();
    }
  }

  // Mount layout once so `<bomcad-viewer>` stays live and interactive in pick mode!
  const initialAsset = currentAsset();
  stage.innerHTML = `
    <div class="view-header">
      <div>
        <h1 class="view-title">As-Built 3D Field Digital Twin</h1>
        <p class="view-subtitle">
          Frozen shipped CAD + as-built BOM genealogy · Click any 3D solid in <code>Pick</code> mode to walk multi-hop ECO supersessions &amp; quote spares
        </p>
      </div>
      <div class="view-actions">
        <label class="control-group">
          <span class="control-label">Serialized Asset</span>
          <select id="field-asset-select" class="top-select">
            ${assets.map((a, idx) => `
              <option value="${idx}" ${idx === selectedAssetIdx ? "selected" : ""}>
                ${esc(a.serial_no)} · ${esc(a.description || a.part_id)} (Shipped ${esc(fmtDate(a.ship_date))})
              </option>
            `).join("")}
          </select>
        </label>
        <button type="button" class="btn btn-subtle btn-sm" id="field-reset-cam">Reset 3D View</button>
      </div>
    </div>

    <div class="card">
      <div class="field-meta-bar" id="field-asset-meta"></div>
    </div>

    <!-- Hero 2-Column 3D Field Digital Twin — ABOVE THE FOLD -->
    <div class="field-hero-grid">
      <div class="stack">
        ${viewerHostHtml({
          id: "field-viewer",
          src: assetMeshUrl(initialAsset),
          mode: "pick",
          height: 410,
          theme: ctx.theme,
          subtitle: "Pick mode active: click any face on the shipped 3D model to resolve spares via ECO supersessions",
        })}
      </div>

      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">As-Built Shipped Component Tree</h2>
            <div class="card-subtitle">Click any component row to highlight in 3D &amp; resolve ECO spares</div>
          </div>
          <span class="endpoint-pill">POST /api/field/pick-spare</span>
        </div>
        <div class="card-body" style="max-height: 415px; overflow-y: auto;">
          <div class="tree-list" id="field-bom-tree"></div>
        </div>
      </div>
    </div>

    <!-- ECO-Resolved Spare Parts Quote + Multi-Hop Supersession Chain -->
    <div id="field-resolution-host"></div>

    <div id="field-service-history"></div>
  `;

  const viewer = stage.querySelector("#field-viewer");
  const facts = stage.querySelector("#field-viewer-facts");
  mountedMesh = assetMeshUrl(initialAsset);

  bindViewerTelemetry(viewer, facts, {
    onPick(detail) {
      const solid = detail?.solid || detail?.request?.solid || "";
      if (solid) {
        ctx.toast(`3D Picked solid: ${solid}`);
        runPickSpare(solid);
      }
    },
    onSelect(detail) {
      if (detail?.solid) {
        runPickSpare(detail.solid);
      }
    },
  });

  stage.querySelector("#field-asset-select")?.addEventListener("change", (ev) => {
    selectedAssetIdx = Number(ev.target.value);
    lastPickedSolid = "";
    resolution = null;
    pickError = null;
    syncDynamicPanels();
  });

  stage.querySelector("#field-reset-cam")?.addEventListener("click", () => {
    viewer?.clear?.();
    viewer?.frame?.();
  });

  syncDynamicPanels();

  // Automatically resolve the first wear part on the shipped twin so the user immediately sees live 3-hop ECO resolution!
  const flatInitial = flattenAsBuiltTree(initialAsset.as_built_bom);
  const defaultWear =
    flatInitial.find(({ node }) => node.is_wear_part && node.solid_names?.length) ||
    flatInitial.find(({ node }) => node.solid_names?.length);
  if (defaultWear) {
    await runPickSpare(defaultWear.node.solid_names[0], { previewOnly: true });
  }
}
