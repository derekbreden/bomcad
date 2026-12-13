// View 4: Double-Entry Stock Ledger, Procurement & Live homesodamachine.com Reconciliation
// Live endpoints: GET /api/ledger/stock?company= + GET /api/procure/orders + GET /api/procure/homesodamachine

import {
  accountLabel,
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
import {
  badge,
  banner,
  emptyState,
  errorBanner,
  kpiCard,
  partLink,
  statusTone,
  tcodeBadge,
} from "../lib/ui.js";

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

  // Interactive ME21N (Create PO) & MIGO 101 (Goods Receipt) state
  let me21nOpen = false;
  let me21nBusy = false;
  let me21nResult = null;
  let me21nError = null;
  let me21nForm = {
    company: ctx.entity || "US01",
    plant: "",
    vendor_id: "",
    part_id: "",
    qty: "5",
    unit_price: "150.00",
    auto_approve: true,
  };

  let migoOpen = false;
  let migoBusy = false;
  let migoResult = null;
  let migoError = null;
  let migoForm = {
    po_id: "",
    part_id: "",
    plant: "",
    sloc: "RAW",
    qty: "5",
    unit_cost: "",
    posting_date: "2027-01-05",
  };

  function defaultPlantForCompany(co, knownPositions, knownPos) {
    const fromPos = knownPositions.find((p) => (p.key?.company || p.company) === co);
    if (fromPos?.key?.plant || fromPos?.plant) return fromPos.key?.plant || fromPos.plant;
    const fromPo = knownPos.find((po) => po.company === co);
    if (fromPo?.plant) return fromPo.plant;
    if (co === "DE01") return "DE-01";
    if (co === "MX01") return "MX-01";
    return co ? `${co.slice(0, 2)}-01` : "US-01";
  }

  function renderMe21nResult() {
    if (me21nError) {
      return errorBanner(me21nError, { context: "Create Purchase Order (ME21N) Failed" });
    }
    if (!me21nResult) return "";
    const po = me21nResult.purchase_order || {};
    const firstLine = (po.lines || [])[0] || {};
    return `
      <div class="banner banner-pass" role="status">
        <div>
          <div class="banner-title">Purchase Order Created · <span class="mono">${esc(po.id || "PO")}</span> (${esc(fmtEnum(po.status || "draft"))})</div>
          <div style="margin-top: 2px;">
            ${esc(po.company || "")} / ${esc(po.plant || "")} · Vendor <strong class="mono">${esc(po.vendor_id || "")}</strong>
            ${firstLine.part_id ? ` · ${partLink(firstLine.part_id)} × <strong class="mono">${esc(fmtQty(firstLine.ordered_qty, firstLine.unit || ""))}</strong>` : ""}
            · Total <strong class="mono">${esc(fmtMoney(me21nResult.total_ordered, me21nResult.currency || po.currency || "USD"))}</strong>
            ${me21nResult.events_emitted != null ? ` · ${esc(me21nResult.events_emitted)} SSE event(s)` : ""}
          </div>
        </div>
        ${po.id && String(po.status || "").toLowerCase() !== "draft" ? `
          <button type="button" class="btn btn-primary btn-xs" id="me21n-prefill-migo">
            Receive via MIGO 101 →
          </button>
        ` : ""}
      </div>
    `;
  }

  function renderMigoResult() {
    if (migoError) {
      return errorBanner(migoError, { context: "Post Goods Receipt (MIGO 101) Failed" });
    }
    if (!migoResult) return "";
    const mov = migoResult.movement || {};
    const je = migoResult.journal_entry || null;
    const jeLines = Array.isArray(je?.lines) ? je.lines : [];
    const varianceNum = Math.abs(toNum(migoResult.subledger_gl_variance, 0));
    const reconciled = migoResult.is_reconciled !== false && varianceNum < 0.005;
    const ccy = mov.currency || "USD";

    return `
      <div class="stack" style="gap: 8px;">
        <div class="verdict-banner ${reconciled ? "verdict-pass" : "verdict-blocked"}">
          <div>
            <div class="verdict-headline">
              MIGO ${esc(mov.sap_code || "101")} POSTED · ${esc(mov.po_id || "")} → ${esc(mov.company || "")}/${esc(mov.plant || "")}/${esc(mov.storage_location || "")}
            </div>
            <div style="margin-top: 3px; font-size: 12.5px;">
              Received ${partLink(mov.part_id)} × <strong class="mono">${esc(fmtQty(mov.qty, mov.unit || ""))}</strong>
              @ <strong class="mono">${esc(fmtMoney(mov.unit_cost, ccy))}</strong>
              = <strong class="mono">${esc(fmtMoney(mov.total_value, ccy))}</strong>
              on <strong class="mono">${esc(fmtDate(mov.posting_date))}</strong>
              ${migoResult.po_status ? ` · PO Status: <strong>${esc(fmtEnum(migoResult.po_status))}</strong>` : ""}
            </div>
          </div>
          <div class="row" style="gap: 6px;">
            ${badge(reconciled ? `GL Variance ${migoResult.subledger_gl_variance ?? "0.00"} · Reconciled` : `Variance ${migoResult.subledger_gl_variance ?? "—"}`, reconciled ? "pass" : "danger")}
            ${migoResult.journal_id ? badge(migoResult.journal_id, "info") : ""}
            ${migoResult.events_emitted != null ? badge(`${migoResult.events_emitted} SSE`, "accent") : ""}
          </div>
        </div>

        ${jeLines.length ? `
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>
                  <th>GL Account</th>
                  <th>Account Name</th>
                  <th>Memo</th>
                  <th class="num">Debit (${esc(ccy)})</th>
                  <th class="num">Credit (${esc(ccy)})</th>
                </tr>
              </thead>
              <tbody>
                ${jeLines.map((l) => `
                  <tr>
                    <td class="mono"><strong>${esc(l.account)}</strong></td>
                    <td>${esc(accountLabel(l.account))}</td>
                    <td class="muted">${esc(l.memo || "MIGO 101 Goods Receipt")}</td>
                    <td class="num mono">${toNum(l.functional_debit ?? l.debit, 0) > 0 ? esc(fmtMoney(l.functional_debit ?? l.debit, l.functional_currency || ccy)) : "—"}</td>
                    <td class="num mono">${toNum(l.functional_credit ?? l.credit, 0) > 0 ? esc(fmtMoney(l.functional_credit ?? l.credit, l.functional_currency || ccy)) : "—"}</td>
                  </tr>
                `).join("")}
              </tbody>
            </table>
          </div>
        ` : ""}
      </div>
    `;
  }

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

      // Collect autocomplete catalogs from live workspace data
      const knownVendors = [...new Set(purchaseOrders.map((po) => po.vendor_id).filter(Boolean))].sort();
      const knownPartsSet = new Set();
      for (const pos of positions) {
        const pid = (pos.key || pos).part_id;
        if (pid) knownPartsSet.add(pid);
      }
      for (const po of purchaseOrders) {
        for (const l of po.lines || []) {
          if (l.part_id) knownPartsSet.add(l.part_id);
        }
      }
      const knownParts = [...knownPartsSet].sort();
      const knownPlants = [...new Set([
        ...positions.map((p) => (p.key || p).plant).filter(Boolean),
        ...purchaseOrders.map((po) => po.plant).filter(Boolean),
        "US-01",
        "DE-01",
        "MX-01",
      ])].sort();

      // Seed sensible defaults on first paint without overwriting user edits
      if (!me21nForm.company || (entityCodes.length && !entityCodes.includes(me21nForm.company))) {
        me21nForm.company = companyFilter || entityCodes[0] || "US01";
      }
      if (!me21nForm.plant) {
        me21nForm.plant = defaultPlantForCompany(me21nForm.company, positions, purchaseOrders);
      }
      if (!me21nForm.vendor_id) {
        me21nForm.vendor_id = knownVendors[0] || "V-HEARTLAND-01";
      }
      if (!me21nForm.part_id) {
        me21nForm.part_id = knownParts[0] || "VT-MOTOR-IEC100";
      }

      // Build list of open/receivable PO lines for MIGO 101 quick selector
      const receivableLines = [];
      for (const po of visiblePos) {
        const st = String(po.status || "").toLowerCase();
        if (st === "closed" || st === "cancelled") continue;
        for (const l of po.lines || []) {
          const openQty = Math.max(0, toNum(l.ordered_qty, 0) - toNum(l.received_qty, 0));
          receivableLines.push({
            key: `${po.id}::${l.line_no ?? 1}::${l.part_id}`,
            po_id: po.id,
            company: po.company,
            plant: po.plant,
            status: po.status,
            part_id: l.part_id,
            open_qty: openQty > 0 ? openQty : toNum(l.ordered_qty, 1),
            unit_price: l.unit_price,
            currency: po.currency,
          });
        }
      }
      if (!migoForm.po_id && receivableLines.length) {
        const first = receivableLines[0];
        migoForm.po_id = first.po_id;
        migoForm.part_id = first.part_id;
        migoForm.plant = first.plant;
        migoForm.qty = String(first.open_qty);
        migoForm.unit_cost = first.unit_price != null ? String(first.unit_price) : "";
      } else if (!migoForm.plant) {
        migoForm.plant = defaultPlantForCompany(companyFilter || entityCodes[0] || "US01", positions, purchaseOrders);
      }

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
              ${badge(`${filteredPositions.length} pools`, "neutral")}
            </div>
            <div class="card-toolbar">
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
                            <td class="mono">${partLink(k.part_id || "")}${k.lot_id ? `<div class="muted" style="font-size:10.5px;">Lot ${esc(k.lot_id)}</div>` : ""}</td>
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
                    ? `${partLink((activePos.key || activePos).part_id)} · ${esc((activePos.key || activePos).plant)} · ${esc(fmtEnum(activePos.valuation_method))}`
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

        <!-- Purchase Orders & 3-Way Match + Interactive ME21N / MIGO 101 -->
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Purchase Orders &amp; 3-Way Match (${visiblePos.length})</h2>
              <div class="card-subtitle">Live PO commitments, goods receipts, and AP 3-way invoice match status · Click any PO to inspect lines</div>
            </div>
            <div class="row" style="gap: 6px;">
              <button type="button" class="btn ${me21nOpen ? "btn-primary" : "btn-subtle"} btn-sm" id="toggle-me21n-btn">
                + Create PO (ME21N)
              </button>
              <button type="button" class="btn ${migoOpen ? "btn-primary" : "btn-subtle"} btn-sm" id="toggle-migo-btn">
                Post Goods Receipt (MIGO 101)
              </button>
            </div>
          </div>

          <!-- Collapsible ME21N & MIGO 101 Interactive Transaction Cards -->
          <div class="card-body stack" style="gap: 10px; border-bottom: 1px solid var(--line);">
            <datalist id="ledger-parts-list">
              ${knownParts.map((pid) => `<option value="${esc(pid)}"></option>`).join("")}
            </datalist>
            <datalist id="ledger-vendors-list">
              ${knownVendors.map((v) => `<option value="${esc(v)}"></option>`).join("")}
            </datalist>
            <datalist id="ledger-plants-list">
              ${knownPlants.map((pl) => `<option value="${esc(pl)}"></option>`).join("")}
            </datalist>
            <datalist id="ledger-slocs-list">
              <option value="RAW"></option>
              <option value="FG"></option>
              <option value="MAIN"></option>
              <option value="QSTK"></option>
            </datalist>

            <details class="action-disclosure" id="me21n-disclosure" ${me21nOpen ? "open" : ""}>
              <summary class="action-disclosure-summary">
                <div class="row" style="gap: 8px;">
                  ${tcodeBadge("ME21N", "Create Purchase Order")}
                  <strong>Create Purchase Order (ME21N)</strong>
                  <span class="muted" style="font-size: 11.5px;">Draft or auto-approve live PO directly into EventStore</span>
                </div>
                <span class="endpoint-pill">POST /api/procure/orders</span>
              </summary>
              <div class="action-disclosure-body stack" style="gap: 10px;">
                <form id="me21n-form" class="stack" style="gap: 10px;">
                  <div class="form-grid">
                    <div class="field">
                      <label for="me21n-company">Company</label>
                      <select id="me21n-company">
                        ${(entityCodes.length ? entityCodes : ["US01", "DE01", "MX01"]).map((co) => `
                          <option value="${esc(co)}" ${me21nForm.company === co ? "selected" : ""}>${esc(co)}</option>
                        `).join("")}
                      </select>
                    </div>
                    <div class="field">
                      <label for="me21n-plant">Plant</label>
                      <input type="text" id="me21n-plant" class="mono" list="ledger-plants-list" value="${esc(me21nForm.plant)}" placeholder="US-01" required>
                    </div>
                    <div class="field">
                      <label for="me21n-vendor">Vendor ID</label>
                      <input type="text" id="me21n-vendor" class="mono" list="ledger-vendors-list" value="${esc(me21nForm.vendor_id)}" placeholder="V-HEARTLAND-01" required>
                    </div>
                    <div class="field">
                      <label for="me21n-part">Part ID</label>
                      <input type="text" id="me21n-part" class="mono" list="ledger-parts-list" value="${esc(me21nForm.part_id)}" placeholder="VT-MOTOR-IEC100" required>
                    </div>
                    <div class="field">
                      <label for="me21n-qty">Qty</label>
                      <input type="number" id="me21n-qty" class="mono" min="0.01" step="any" value="${esc(me21nForm.qty)}" required>
                    </div>
                    <div class="field">
                      <label for="me21n-price">Unit Price</label>
                      <input type="number" id="me21n-price" class="mono" min="0.01" step="0.01" value="${esc(me21nForm.unit_price)}" required>
                    </div>
                  </div>
                  <div class="row-between">
                    <label class="row" style="gap: 6px; cursor: pointer; font-size: 12px;">
                      <input type="checkbox" id="me21n-auto-approve" ${me21nForm.auto_approve ? "checked" : ""}>
                      <span><strong>Auto-Approve PO</strong> <span class="muted">(requires Buyer / Admin <code>ApprovePo</code> RBAC)</span></span>
                    </label>
                    <button type="submit" class="btn btn-primary btn-sm" ${me21nBusy ? "disabled" : ""}>
                      ${me21nBusy ? "Creating PO…" : "Create Purchase Order (ME21N)"}
                    </button>
                  </div>
                </form>
                <div id="me21n-result-host">${renderMe21nResult()}</div>
              </div>
            </details>

            <details class="action-disclosure" id="migo-disclosure" ${migoOpen ? "open" : ""}>
              <summary class="action-disclosure-summary">
                <div class="row" style="gap: 8px;">
                  ${tcodeBadge("MIGO 101", "Goods Receipt against Purchase Order")}
                  <strong>Post Goods Receipt (MIGO 101)</strong>
                  <span class="muted" style="font-size: 11.5px;">Receives into MATDOC + posts balanced Dr 1300 / Cr 2110 GR/IR</span>
                </div>
                <span class="endpoint-pill">POST /api/procure/receive</span>
              </summary>
              <div class="action-disclosure-body stack" style="gap: 10px;">
                <form id="migo-form" class="stack" style="gap: 10px;">
                  ${receivableLines.length ? `
                    <div class="field">
                      <label for="migo-po-preset">Select Open PO Line (Auto-Fill)</label>
                      <select id="migo-po-preset" class="mono">
                        <option value="">— Manual Entry / Pick Open PO Line —</option>
                        ${receivableLines.map((rl) => `
                          <option value="${esc(rl.key)}" ${migoForm.po_id === rl.po_id && migoForm.part_id === rl.part_id ? "selected" : ""}>
                            ${esc(rl.po_id)} · ${esc(rl.part_id)} · ${esc(rl.plant)} · Open ${esc(fmtQty(rl.open_qty))} @ ${esc(fmtMoney(rl.unit_price, rl.currency))} (${esc(fmtEnum(rl.status))})
                          </option>
                        `).join("")}
                      </select>
                    </div>
                  ` : ""}
                  <div class="form-grid">
                    <div class="field">
                      <label for="migo-po-id">PO ID</label>
                      <input type="text" id="migo-po-id" class="mono" value="${esc(migoForm.po_id)}" placeholder="PO-US01-..." required>
                    </div>
                    <div class="field">
                      <label for="migo-part-id">Part ID</label>
                      <input type="text" id="migo-part-id" class="mono" list="ledger-parts-list" value="${esc(migoForm.part_id)}" placeholder="VT-MOTOR-IEC100" required>
                    </div>
                    <div class="field">
                      <label for="migo-plant">Plant</label>
                      <input type="text" id="migo-plant" class="mono" list="ledger-plants-list" value="${esc(migoForm.plant)}" placeholder="US-01">
                    </div>
                    <div class="field">
                      <label for="migo-sloc">Storage Loc (SLoc)</label>
                      <input type="text" id="migo-sloc" class="mono" list="ledger-slocs-list" value="${esc(migoForm.sloc)}" placeholder="RAW" required>
                    </div>
                    <div class="field">
                      <label for="migo-qty">Receipt Qty</label>
                      <input type="number" id="migo-qty" class="mono" min="0.01" step="any" value="${esc(migoForm.qty)}" required>
                    </div>
                    <div class="field">
                      <label for="migo-unit-cost">Unit Cost (opt.)</label>
                      <input type="number" id="migo-unit-cost" class="mono" min="0.01" step="0.01" value="${esc(migoForm.unit_cost)}" placeholder="From PO">
                    </div>
                    <div class="field">
                      <label for="migo-date">Posting Date (OB52)</label>
                      <input type="date" id="migo-date" class="mono" value="${esc(migoForm.posting_date)}">
                    </div>
                  </div>
                  <div class="row-between">
                    <span class="muted" style="font-size: 11.5px;">Requires <code>PostStock</code> RBAC (Warehouse / Admin) &amp; open OB52 period (e.g. <code>2027-01-05</code>).</span>
                    <button type="submit" class="btn btn-primary btn-sm" ${migoBusy ? "disabled" : ""}>
                      ${migoBusy ? "Posting MIGO 101…" : "Post Goods Receipt (MIGO 101)"}
                    </button>
                  </div>
                </form>
                <div id="migo-result-host">${renderMigoResult()}</div>
              </div>
            </details>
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
                        <th>Action</th>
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
                        const st = String(po.status || "").toLowerCase();
                        const canReceive = (st === "approved" || st === "partially_received") && lines.length > 0;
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
                            <td>
                              ${canReceive
                                ? `<button type="button" class="btn btn-subtle btn-xs" data-migo-prefill="${idx}">MIGO 101</button>`
                                : `<span class="muted">—</span>`}
                            </td>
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
          if (companyFilter) {
            me21nForm.company = companyFilter;
            me21nForm.plant = "";
          }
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
        row.addEventListener("click", (ev) => {
          const tgt = ev.target?.nodeType === 1 ? ev.target : ev.target?.parentElement;
          if (tgt?.closest?.("[data-part-360]")) return;
          selectedPositionIdx = Number(row.dataset.posIdx);
          renderView();
        });
      });

      stage.querySelectorAll("[data-po-idx]").forEach((row) => {
        row.addEventListener("click", (ev) => {
          const tgt = ev.target?.nodeType === 1 ? ev.target : ev.target?.parentElement;
          if (tgt?.closest?.("[data-migo-prefill],[data-part-360]")) return;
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

      stage.querySelectorAll("[data-migo-prefill]").forEach((btn) => {
        btn.addEventListener("click", () => {
          const po = visiblePos[Number(btn.dataset.migoPrefill)];
          const line = (po?.lines || []).find((l) => toNum(l.ordered_qty, 0) > toNum(l.received_qty, 0)) || po?.lines?.[0];
          if (!po || !line) return;
          const openQty = Math.max(1, toNum(line.ordered_qty, 1) - toNum(line.received_qty, 0));
          migoForm = {
            ...migoForm,
            po_id: po.id,
            part_id: line.part_id,
            plant: po.plant,
            qty: String(openQty),
            unit_cost: line.unit_price != null ? String(line.unit_price) : "",
          };
          migoOpen = true;
          migoError = null;
          renderView();
        });
      });

      // ME21N & MIGO 101 disclosure toggles
      const me21nDetails = stage.querySelector("#me21n-disclosure");
      const migoDetails = stage.querySelector("#migo-disclosure");
      me21nDetails?.addEventListener("toggle", () => {
        me21nOpen = Boolean(me21nDetails.open);
      });
      migoDetails?.addEventListener("toggle", () => {
        migoOpen = Boolean(migoDetails.open);
      });
      stage.querySelector("#toggle-me21n-btn")?.addEventListener("click", () => {
        me21nOpen = !me21nOpen;
        renderView();
      });
      stage.querySelector("#toggle-migo-btn")?.addEventListener("click", () => {
        migoOpen = !migoOpen;
        renderView();
      });

      // Sync ME21N company -> default plant suggestion
      stage.querySelector("#me21n-company")?.addEventListener("change", (ev) => {
        me21nForm.company = ev.target.value;
        me21nForm.plant = defaultPlantForCompany(me21nForm.company, positions, purchaseOrders);
        const plInp = stage.querySelector("#me21n-plant");
        if (plInp) plInp.value = me21nForm.plant;
      });

      // Submit ME21N Create Purchase Order
      stage.querySelector("#me21n-form")?.addEventListener("submit", async (ev) => {
        ev.preventDefault();
        if (me21nBusy) return;
        me21nForm = {
          company: stage.querySelector("#me21n-company")?.value || me21nForm.company,
          plant: stage.querySelector("#me21n-plant")?.value?.trim() || "",
          vendor_id: stage.querySelector("#me21n-vendor")?.value?.trim() || "",
          part_id: stage.querySelector("#me21n-part")?.value?.trim() || "",
          qty: stage.querySelector("#me21n-qty")?.value?.trim() || "1",
          unit_price: stage.querySelector("#me21n-price")?.value?.trim() || "1",
          auto_approve: Boolean(stage.querySelector("#me21n-auto-approve")?.checked),
        };
        me21nOpen = true;
        me21nBusy = true;
        me21nError = null;
        me21nResult = null;
        renderView();
        try {
          const res = await ctx.api.createPurchaseOrder({
            company: me21nForm.company,
            plant: me21nForm.plant || undefined,
            vendor_id: me21nForm.vendor_id,
            part_id: me21nForm.part_id,
            qty: me21nForm.qty,
            unit_price: me21nForm.unit_price,
            auto_approve: me21nForm.auto_approve,
          });
          if (isStale()) return;
          me21nResult = res;
          me21nBusy = false;
          ctx.toast(`ME21N Created ${res?.purchase_order?.id || "PO"} (${fmtEnum(res?.purchase_order?.status || "ok")})`, "pass");
          ctx.refreshHealth?.();
          await loadAndRender();
        } catch (err) {
          if (isStale()) return;
          me21nError = err;
          me21nBusy = false;
          renderView();
        }
      });

      stage.querySelector("#me21n-prefill-migo")?.addEventListener("click", () => {
        const po = me21nResult?.purchase_order;
        const line = po?.lines?.[0];
        if (!po || !line) return;
        migoForm = {
          ...migoForm,
          po_id: po.id,
          part_id: line.part_id,
          plant: po.plant,
          qty: String(line.ordered_qty),
          unit_cost: String(line.unit_price),
        };
        migoOpen = true;
        migoError = null;
        renderView();
      });

      // MIGO 101 preset selector auto-fill
      stage.querySelector("#migo-po-preset")?.addEventListener("change", (ev) => {
        const key = ev.target.value;
        const chosen = receivableLines.find((r) => r.key === key);
        if (!chosen) return;
        migoForm = {
          ...migoForm,
          po_id: chosen.po_id,
          part_id: chosen.part_id,
          plant: chosen.plant,
          qty: String(chosen.open_qty),
          unit_cost: chosen.unit_price != null ? String(chosen.unit_price) : "",
        };
        migoOpen = true;
        renderView();
      });

      // Submit MIGO 101 Goods Receipt
      stage.querySelector("#migo-form")?.addEventListener("submit", async (ev) => {
        ev.preventDefault();
        if (migoBusy) return;
        migoForm = {
          po_id: stage.querySelector("#migo-po-id")?.value?.trim() || "",
          part_id: stage.querySelector("#migo-part-id")?.value?.trim() || "",
          plant: stage.querySelector("#migo-plant")?.value?.trim() || "",
          sloc: stage.querySelector("#migo-sloc")?.value?.trim() || "RAW",
          qty: stage.querySelector("#migo-qty")?.value?.trim() || "1",
          unit_cost: stage.querySelector("#migo-unit-cost")?.value?.trim() || "",
          posting_date: stage.querySelector("#migo-date")?.value?.trim() || "2027-01-05",
        };
        migoOpen = true;
        migoBusy = true;
        migoError = null;
        migoResult = null;
        renderView();
        try {
          const payload = {
            po_id: migoForm.po_id,
            part_id: migoForm.part_id,
            sloc: migoForm.sloc,
            qty: migoForm.qty,
            posting_date: migoForm.posting_date || undefined,
            plant: migoForm.plant || undefined,
          };
          if (migoForm.unit_cost !== "") {
            payload.unit_cost = migoForm.unit_cost;
          }
          const res = await ctx.api.receiveGoods(payload);
          if (isStale()) return;
          migoResult = res;
          migoBusy = false;
          ctx.toast(`MIGO 101 Posted ${res?.movement?.po_id || ""} · GL Δ ${res?.subledger_gl_variance ?? "0.00"}`, "pass");
          ctx.refreshHealth?.();
          await loadAndRender();
        } catch (err) {
          if (isStale()) return;
          migoError = err;
          migoBusy = false;
          renderView();
        }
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
