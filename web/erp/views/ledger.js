// View 4: Double-Entry Stock Ledger, Procurement & Live homesodamachine.com Reconciliation
// Live endpoints: GET /api/ledger/stock?company= + GET /api/procure/orders + GET /api/procure/homesodamachine

import {
  esc,
  fmtDate,
  fmtEnum,
  fmtMoney,
  fmtNum,
  fmtQty,
  pick,
  stockBucketKind,
  stockBucketLabel,
  toNum,
} from "../lib/format.js";
import { badge, emptyState, errorBanner, kpiCard, statusTone } from "../lib/ui.js";

function positionTotalValue(pos) {
  if (pos.total_value !== undefined) return toNum(pos.total_value, 0);
  if (Array.isArray(pos.layers)) {
    return pos.layers.reduce((sum, l) => sum + toNum(l.remaining_value, 0), 0);
  }
  return 0;
}

export async function renderLedger(stage, ctx, isStale) {
  let companyFilter = ctx.entity || "";
  let bucketFilter = "all";
  let selectedPositionIdx = 0;

  async function loadAndRender() {
    const [stockRes, poRes, hsmRes] = await Promise.allSettled([
      ctx.api.stockLedger(companyFilter),
      ctx.api.purchaseOrders(),
      ctx.api.homesodamachine(),
    ]);
    if (isStale()) return;

    const stockData = stockRes.status === "fulfilled" ? stockRes.value || {} : null;
    const poData = poRes.status === "fulfilled" ? poRes.value : null;
    const hsmData = hsmRes.status === "fulfilled" ? hsmRes.value : null;

    let positions = [];
    let reconciliations = [];
    if (Array.isArray(stockData?.companies)) {
      for (const coBlock of stockData.companies) {
        if (Array.isArray(coBlock.positions)) positions.push(...coBlock.positions);
        if (coBlock.reconciliation) reconciliations.push(coBlock.reconciliation);
      }
    } else {
      positions = Array.isArray(stockData?.positions)
        ? stockData.positions
        : Array.isArray(stockData)
          ? stockData
          : [];
      reconciliations = Array.isArray(stockData?.reconciliations)
        ? stockData.reconciliations
        : stockData?.reconciliation
          ? [stockData.reconciliation]
          : [];
    }

    const purchaseOrders = Array.isArray(poData)
      ? poData
      : (poData?.purchase_orders || poData?.orders || []);

    const companies = (ctx.companies || [])
      .map((c) => (typeof c === "string" ? c : c.code || c.company))
      .filter(Boolean);
    const entityCodes = companies.length
      ? companies
      : [...new Set(positions.map((p) => p.key?.company || p.company).filter(Boolean))];

    const renderView = () => {
      // Bucket totals from live positions
      const bucketTotals = {
        unrestricted: { qty: 0, value: 0, count: 0 },
        q_stock: { qty: 0, value: 0, count: 0 },
        quarantine: { qty: 0, value: 0, count: 0 },
        in_transit: { qty: 0, value: 0, count: 0 },
        blocked: { qty: 0, value: 0, count: 0 },
      };

      for (const pos of positions) {
        const b = stockBucketKind(pos.key?.bucket ?? pos.bucket);
        const slot = b.includes("q_stock")
          ? "q_stock"
          : b.includes("quarantine")
            ? "quarantine"
            : b.includes("transit")
              ? "in_transit"
              : b.includes("blocked")
                ? "blocked"
                : "unrestricted";
        bucketTotals[slot].qty += toNum(pos.on_hand, 0);
        bucketTotals[slot].value += positionTotalValue(pos);
        bucketTotals[slot].count += 1;
      }

      const filteredPositions = positions.filter((pos) => {
        if (bucketFilter === "all") return true;
        const b = stockBucketKind(pos.key?.bucket ?? pos.bucket);
        if (bucketFilter === "q_stock") return b.includes("q_stock");
        return b.includes(bucketFilter);
      });
      const activePos = filteredPositions[selectedPositionIdx] || filteredPositions[0] || null;

      // Subledger vs GL reconciliation badge
      const allReconciled =
        reconciliations.length > 0 &&
        reconciliations.every((r) => r.is_reconciled !== false && Math.abs(toNum(r.difference, 0)) < 0.005);
      const maxDiff = reconciliations.reduce(
        (m, r) => Math.max(m, Math.abs(toNum(r.difference, 0))),
        0,
      );

      // Filter POs by company if entity selected
      const visiblePos = companyFilter
        ? purchaseOrders.filter((po) => po.company === companyFilter)
        : purchaseOrders;

      stage.innerHTML = `
        <div class="view-header">
          <div>
            <h1 class="view-title">Double-Entry Stock Ledger, Procurement &amp; Live <code>homesodamachine</code></h1>
            <p class="view-subtitle">
              7-dimensional MATDOC positions, FIFO cost layers, exact Subledger == GL inventory proof, 3-Way PO match, and live read-only HSM ledger
            </p>
          </div>
          <div class="view-actions">
            <div class="segmented" role="tablist" aria-label="Filter company">
              <button type="button" class="${companyFilter === "" ? "active" : ""}" data-ledger-co="">All</button>
              ${entityCodes.map((co) => `<button type="button" class="${companyFilter === co ? "active" : ""}" data-ledger-co="${esc(co)}">${esc(co)}</button>`).join("")}
            </div>
            ${reconciliations.length
              ? badge(
                  allReconciled
                    ? `Subledger == GL · 0.00 Variance`
                    : `Subledger Variance: ${fmtNum(maxDiff, 2)}`,
                  allReconciled ? "pass" : "danger",
                )
              : ""}
          </div>
        </div>

        ${stockRes.status === "rejected" ? errorBanner(stockRes.reason, { context: "Could not load /api/ledger/stock" }) : ""}

        <!-- Stock Bucket Breakdown -->
        <div class="kpi-grid">
          ${kpiCard({
            label: "Unrestricted Stock",
            value: fmtNum(bucketTotals.unrestricted.qty, 0),
            meta: `${bucketTotals.unrestricted.count} pools · Val ${fmtNum(bucketTotals.unrestricted.value, 2)}`,
            tone: "pass",
          })}
          ${kpiCard({
            label: "Project Q-Stock (1330)",
            value: fmtNum(bucketTotals.q_stock.qty, 0),
            meta: `${bucketTotals.q_stock.count} WBS pools · Val ${fmtNum(bucketTotals.q_stock.value, 2)}`,
            tone: "info",
          })}
          ${kpiCard({
            label: "Quarantine (1340)",
            value: fmtNum(bucketTotals.quarantine.qty, 0),
            meta: `${bucketTotals.quarantine.count} lots · Val ${fmtNum(bucketTotals.quarantine.value, 2)}`,
            tone: bucketTotals.quarantine.qty > 0 ? "warn" : "neutral",
          })}
          ${kpiCard({
            label: "In-Transit STO (1390)",
            value: fmtNum(bucketTotals.in_transit.qty, 0),
            meta: `${bucketTotals.in_transit.count} shipments · Val ${fmtNum(bucketTotals.in_transit.value, 2)}`,
            tone: "accent",
          })}
        </div>

        <!-- Subledger-to-GL Proof Table -->
        ${reconciliations.length ? `
          <div class="card">
            <div class="card-header">
              <div>
                <h2 class="card-title">Subledger-to-GL Inventory Proof (<code>1300</code>–<code>1390</code>)</h2>
                <div class="card-subtitle">Live replay verification comparing FIFO stock layers against Universal Journal GL balances</div>
              </div>
              ${badge(allReconciled ? "VERIFIED 0.00 VARIANCE" : "MISMATCH", allReconciled ? "pass" : "danger")}
            </div>
            <div class="card-body-flush">
              <div class="table-wrap">
                <table class="data-table">
                  <thead>
                    <tr>
                      <th>Company</th>
                      <th class="num">Subledger Stock</th>
                      <th class="num">Subledger WIP</th>
                      <th class="num">Subledger Total</th>
                      <th class="num">GL Raw 1300</th>
                      <th class="num">GL WIP 1310</th>
                      <th class="num">GL FG 1320</th>
                      <th class="num">GL Q-Stock 1330</th>
                      <th class="num">GL Total</th>
                      <th class="num">Variance</th>
                      <th>Proof</th>
                    </tr>
                  </thead>
                  <tbody>
                    ${reconciliations.map((r) => {
                      const ok = r.is_reconciled !== false && Math.abs(toNum(r.difference, 0)) < 0.005;
                      return `
                        <tr>
                          <td class="mono"><strong>${esc(r.company)}</strong></td>
                          <td class="num mono">${esc(fmtNum(r.subledger_stock_value))}</td>
                          <td class="num mono">${esc(fmtNum(r.subledger_wip_value))}</td>
                          <td class="num mono"><strong>${esc(fmtNum(r.subledger_total_value))}</strong></td>
                          <td class="num mono">${esc(fmtNum(r.gl_raw_1300))}</td>
                          <td class="num mono">${esc(fmtNum(r.gl_wip_1310))}</td>
                          <td class="num mono">${esc(fmtNum(r.gl_fg_1320))}</td>
                          <td class="num mono">${esc(fmtNum(r.gl_q_stock_1330))}</td>
                          <td class="num mono"><strong>${esc(fmtNum(r.gl_inventory_total))}</strong></td>
                          <td class="num mono ${ok ? "text-pass" : "text-danger"}"><strong>${esc(fmtNum(r.difference))}</strong></td>
                          <td>${badge(ok ? "0.00 Proof" : "Variance", ok ? "pass" : "danger")}</td>
                        </tr>
                      `;
                    }).join("")}
                  </tbody>
                </table>
              </div>
            </div>
          </div>
        ` : ""}

        <!-- Stock Positions & FIFO Cost Layers (Stacked Full-Width Cards) -->
        <div class="stack">
          <div class="card">
            <div class="card-header">
              <div>
                <h2 class="card-title">Live MATDOC Stock Positions (${filteredPositions.length})</h2>
                <div class="card-subtitle">Click any row to inspect open FIFO cost layers below</div>
              </div>
              <div class="chip-row">
                ${[
                  ["all", "All"],
                  ["unrestricted", "Unrestricted"],
                  ["q_stock", "Q-Stock"],
                  ["quarantine", "Quarantine"],
                  ["in_transit", "In-Transit"],
                ].map(([id, lbl]) => `
                  <button type="button" class="chip ${bucketFilter === id ? "active" : ""}" data-bucket="${id}">${lbl}</button>
                `).join("")}
              </div>
            </div>
            <div class="card-body-flush">
              ${filteredPositions.length ? `
                <div class="table-wrap" style="max-height: 360px; overflow-y: auto;">
                  <table class="data-table">
                    <thead>
                      <tr>
                        <th>Entity / Plant</th>
                        <th>Part ID</th>
                        <th>SLoc</th>
                        <th>Bucket</th>
                        <th class="num">On Hand</th>
                        <th class="num">Reserved</th>
                        <th class="num">Valuation</th>
                        <th class="num">Layers</th>
                      </tr>
                    </thead>
                    <tbody>
                      ${filteredPositions.map((pos, idx) => {
                        const k = pos.key || pos;
                        const val = positionTotalValue(pos);
                        const ccy = pos.currency || "";
                        const bLbl = stockBucketLabel(k.bucket);
                        return `
                          <tr class="clickable ${idx === selectedPositionIdx ? "selected" : ""}" data-pos-idx="${idx}">
                            <td class="mono">${esc(k.company || "")} / ${esc(k.plant || "")}</td>
                            <td class="mono"><strong>${esc(k.part_id || "")}</strong>${k.lot_id ? `<div class="muted" style="font-size:10.5px;">Lot ${esc(k.lot_id)}</div>` : ""}</td>
                            <td class="mono muted">${esc(k.storage_location || "—")}</td>
                            <td>${badge(bLbl, statusTone(stockBucketKind(k.bucket)))}</td>
                            <td class="num mono">${esc(fmtQty(pos.on_hand, pos.base_unit))}</td>
                            <td class="num mono muted">${esc(fmtQty(pos.reserved))}</td>
                            <td class="num mono"><strong>${esc(fmtMoney(val, ccy))}</strong></td>
                            <td class="num mono">${(pos.layers || []).length}</td>
                          </tr>
                        `;
                      }).join("")}
                    </tbody>
                  </table>
                </div>
              ` : emptyState("No stock positions in this bucket")}
            </div>
          </div>

          <div class="card">
            <div class="card-header">
              <div>
                <h2 class="card-title">FIFO Cost Layers</h2>
                <div class="card-subtitle mono">
                  ${activePos
                    ? `${esc((activePos.key || activePos).part_id)} · ${esc((activePos.key || activePos).plant)} · ${esc(fmtEnum(activePos.valuation_method))}`
                    : "Select a stock position above"}
                </div>
              </div>
              ${activePos ? badge(`${(activePos.layers || []).length} open layer(s)`, "accent") : ""}
            </div>
            <div class="card-body-flush">
              ${activePos?.layers?.length ? `
                <div class="table-wrap" style="max-height: 320px; overflow-y: auto;">
                  <table class="data-table">
                    <thead>
                      <tr>
                        <th>Received</th>
                        <th>Layer / Ref</th>
                        <th class="num">Rem Qty</th>
                        <th class="num">Unit Cost</th>
                        <th class="num">Rem Value</th>
                      </tr>
                    </thead>
                    <tbody>
                      ${activePos.layers.map((l) => {
                        const rawRef = String(l.reference || l.source_reference || l.layer_id || "—");
                        const displayRef = rawRef.replaceAll("|", " | ");
                        return `
                          <tr>
                            <td class="mono">${esc(fmtDate(l.received_at || l.posting_date))}</td>
                            <td class="mono muted layer-ref" title="${esc(rawRef)}">${esc(displayRef)}</td>
                            <td class="num mono">${esc(fmtQty(l.remaining_qty))}</td>
                            <td class="num mono">${esc(fmtMoney(l.unit_cost, activePos.currency))}</td>
                            <td class="num mono"><strong>${esc(fmtMoney(l.remaining_value, activePos.currency))}</strong></td>
                          </tr>
                        `;
                      }).join("")}
                    </tbody>
                  </table>
                </div>
              ` : emptyState("No open FIFO cost layers", "Click any stock position above to inspect its open valuation layers.")}
            </div>
          </div>
        </div>

        <!-- Purchase Orders & 3-Way Match -->
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Purchase Orders &amp; 3-Way Match (${visiblePos.length})</h2>
              <div class="card-subtitle">Live PO commitments, goods receipts, and AP 3-way invoice match status · Click any PO to inspect lines</div>
            </div>
          </div>
          <div class="card-body-flush">
            ${poRes.status === "rejected"
              ? errorBanner(poRes.reason, { context: "Could not load /api/procure/orders" })
              : visiblePos.length ? `
                <div class="table-wrap" style="max-height: 320px; overflow-y: auto;">
                  <table class="data-table">
                    <thead>
                      <tr>
                        <th>PO ID</th>
                        <th>Company / Plant</th>
                        <th>Vendor</th>
                        <th>Status</th>
                        <th class="num">Lines</th>
                        <th class="num">Ordered</th>
                        <th class="num">Received</th>
                        <th class="num">Invoiced</th>
                        <th class="num">Total Value</th>
                      </tr>
                    </thead>
                    <tbody>
                      ${visiblePos.map((po, idx) => {
                        const lines = po.lines || [];
                        const ordQty = lines.reduce((s, l) => s + toNum(l.ordered_qty, 0), 0);
                        const recQty = lines.reduce((s, l) => s + toNum(l.received_qty, 0), 0);
                        const invQty = lines.reduce((s, l) => s + toNum(l.invoiced_qty, 0), 0);
                        const totalVal = lines.reduce(
                          (s, l) => s + toNum(l.ordered_qty, 0) * toNum(l.unit_price, 0),
                          0,
                        );
                        return `
                          <tr class="clickable" data-po-idx="${idx}">
                            <td class="mono"><strong>${esc(po.id)}</strong></td>
                            <td class="mono">${esc(po.company)} / ${esc(po.plant)}</td>
                            <td class="mono">${esc(po.vendor_id)}</td>
                            <td>${badge(fmtEnum(po.status), statusTone(po.status))}</td>
                            <td class="num mono">${lines.length}</td>
                            <td class="num mono">${esc(fmtQty(ordQty))}</td>
                            <td class="num mono">${esc(fmtQty(recQty))}</td>
                            <td class="num mono">${esc(fmtQty(invQty))}</td>
                            <td class="num mono"><strong>${esc(fmtMoney(totalVal, po.currency))}</strong></td>
                          </tr>
                        `;
                      }).join("")}
                    </tbody>
                  </table>
                </div>
              ` : emptyState("No purchase orders found")}
          </div>
        </div>

        <!-- Dedicated Live homesodamachine.com Read-Only Reconciliation Panel -->
        ${renderHsmPanel(hsmRes, hsmData)}
      `;

      // Wire controls
      stage.querySelectorAll("[data-ledger-co]").forEach((btn) => {
        btn.addEventListener("click", () => {
          companyFilter = btn.dataset.ledgerCo;
          selectedPositionIdx = 0;
          loadAndRender();
        });
      });

      stage.querySelectorAll("[data-bucket]").forEach((btn) => {
        btn.addEventListener("click", () => {
          bucketFilter = btn.dataset.bucket;
          selectedPositionIdx = 0;
          renderView();
        });
      });

      stage.querySelectorAll("[data-pos-idx]").forEach((row) => {
        row.addEventListener("click", () => {
          selectedPositionIdx = Number(row.dataset.posIdx);
          renderView();
        });
      });

      stage.querySelectorAll("[data-po-idx]").forEach((row) => {
        row.addEventListener("click", () => {
          const po = visiblePos[Number(row.dataset.poIdx)];
          if (!po) return;
          ctx.openCodeDrawer({
            title: `Purchase Order · ${po.id}`,
            subtitle: `${po.company} / ${po.plant} · Vendor ${po.vendor_id} · ${fmtEnum(po.status)}`,
            content: JSON.stringify(po, null, 2),
            contentType: "application/json",
          });
        });
      });
    };

    renderView();
  }

  function renderHsmPanel(hsmRes, hsmData) {
    if (hsmRes.status === "rejected" || !hsmData || hsmData.available === false) {
      const note =
        hsmRes.status === "rejected"
          ? hsmRes.reason?.message || "Optional homesodamachine dataset not mounted on this server."
          : "The optional homesodamachine repository was not present on disk when bomcad serve scanned this workspace.";
      return `
        <div class="card">
          <div class="card-header">
            <h2 class="card-title">Live <code>homesodamachine.com</code> Read-Only Reconciliation</h2>
            ${badge("Optional Dataset Absent", "neutral")}
          </div>
          <div class="card-body">
            <p class="muted" style="margin: 0;">${esc(note)}</p>
          </div>
        </div>
      `;
    }

    const r = hsmData.report || hsmData;
    const discrepancies = Array.isArray(r.discrepancies) ? r.discrepancies : [];
    const deltaZero = Math.abs(toNum(r.purchase_spend_delta, 0)) < 0.005;
    const isClean = discrepancies.length === 0 && deltaZero && r.bom_is_acyclic !== false;
    const partsByKind = r.parts_by_kind ? Object.entries(r.parts_by_kind) : [];
    const spendByPurpose = r.spend_by_purpose ? Object.entries(r.spend_by_purpose) : [];

    return `
      <div class="card" style="border-color: ${isClean ? "var(--pass-border)" : "var(--danger-border)"};">
        <div class="card-header">
          <div>
            <h2 class="card-title">Live <code>homesodamachine.com</code> Read-Only Reconciliation</h2>
            <div class="card-subtitle mono">${esc(r.hsm_root || "Read-only reconciliation against hardware/ledger/")}</div>
          </div>
          <div class="row">
            ${badge(r.bom_is_acyclic !== false ? "BOM Acyclic" : "BOM Cycle", r.bom_is_acyclic !== false ? "pass" : "danger")}
            ${badge(isClean ? "0 Discrepancies · Exact Cent" : `${discrepancies.length} Discrepancies`, isClean ? "pass" : "danger")}
          </div>
        </div>
        <div class="card-body stack">
          <div class="kpi-grid kpi-grid-3">
            ${kpiCard({ label: "Parts / SKUs", value: fmtNum(r.parts_total, 0), meta: `${r.bom_assemblies ?? "—"} assemblies · ${r.bom_edges ?? "—"} edges · depth ${r.bom_max_depth ?? "—"}`, tone: "accent" })}
            ${kpiCard({ label: "Computed Spend", value: fmtMoney(r.purchase_spend_computed, "USD"), meta: `Declared ${fmtMoney(r.purchase_spend_summary_declared, "USD")} · Δ ${fmtMoney(r.purchase_spend_delta, "USD")}`, tone: deltaZero ? "pass" : "danger" })}
            ${kpiCard({ label: "Stock Resources", value: fmtNum(r.stock_resources_total, 0), meta: `${r.stock_events_total ?? "—"} stock events · ${r.orders_total ?? "—"} orders` })}
            ${kpiCard({ label: "Labor Time", value: `${fmtNum(r.labor_total_minutes, 1)} min`, meta: `${r.labor_operations ?? "—"} ops across ${r.labor_sections ?? "—"} sections` })}
            ${kpiCard({ label: "Machine Time", value: `${fmtNum(r.machine_time_declared_minutes, 1)} min`, meta: `Row sum ${fmtNum(r.machine_time_row_sum_minutes, 1)} min · ${r.machine_time_operations ?? "—"} ops` })}
            ${kpiCard({ label: "Clearance Coupons", value: fmtNum(r.fitted_checks_total, 0), meta: `${r.fitted_unique_materials ?? "—"} materials · ${r.events_ingested ?? "—"} events`, tone: "info" })}
          </div>

          <div class="grid-2">
            ${partsByKind.length ? `
              <div>
                <div class="control-label" style="margin-bottom: 6px;">Materials by Kind</div>
                <table class="data-table">
                  <thead><tr><th>Material Kind</th><th class="num">SKU Count</th></tr></thead>
                  <tbody>
                    ${partsByKind.map(([k, v]) => `<tr><td>${esc(fmtEnum(k))}</td><td class="num mono">${esc(fmtNum(v, 0))}</td></tr>`).join("")}
                  </tbody>
                </table>
              </div>
            ` : ""}

            ${spendByPurpose.length ? `
              <div>
                <div class="control-label" style="margin-bottom: 6px;">Verified Spend by Purpose</div>
                <table class="data-table">
                  <thead><tr><th>Purpose</th><th class="num">Amount</th></tr></thead>
                  <tbody>
                    ${spendByPurpose.map(([k, v]) => `<tr><td>${esc(fmtEnum(k))}</td><td class="num mono">${esc(fmtMoney(v, "USD"))}</td></tr>`).join("")}
                  </tbody>
                </table>
              </div>
            ` : ""}
          </div>

          ${discrepancies.length ? `
            <div class="banner banner-danger">
              <div>
                <div class="banner-title">Reconciliation Discrepancies (${discrepancies.length})</div>
                <div>${discrepancies.map((d) => `• ${esc(d)}`).join("<br>")}</div>
              </div>
            </div>
          ` : ""}
        </div>
      </div>
    `;
  }

  await loadAndRender();
}
