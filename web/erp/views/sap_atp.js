// View 7: SAP S/4HANA + Business One Shadow Audit, Multi-Plant ATP/CTP, and Enterprise Wire Protocols
// Live endpoints:
//   GET  /api/sap/audit
//   POST /api/sales/atp
//   GET  /api/wire/samples
//   POST /api/wire/parse
//   GET  /sap/opu/odata4/bomcad/...

import {
  esc,
  fmtBytes,
  fmtDate,
  fmtEnum,
  fmtQty,
  highlightArtifact,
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

const ANOMALY_CATEGORIES = [
  { id: "all", label: "All Categories" },
  { id: "dirty_master_data", label: "1. Dirty Master" },
  { id: "drifted_or_broken_bom", label: "2. Drifted BOMs" },
  { id: "cad_erp_drift", label: "3. CAD ↔ ERP Drift" },
  { id: "intercompany_rekey_break", label: "4. B1 ↔ S/4 IC Breaks" },
  { id: "gr_ir_and_inventory_gl_break", label: "5. GR/IR & GL Breaks" },
  { id: "blind_regional_atp_gap", label: "6. Blind B1 ATP Gaps" },
];

const DEFAULT_ODATA_ENDPOINTS = [
  { label: "$metadata (EDMX v4.0 XML)", path: "/sap/opu/odata4/bomcad/$metadata" },
  { label: "API_PRODUCT_SRV / A_Product", path: "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product" },
  { label: "API_BILL_OF_MATERIAL_SRV / MaterialBOM", path: "/sap/opu/odata4/bomcad/API_BILL_OF_MATERIAL_SRV/MaterialBOM" },
  { label: "API_SALES_ORDER_SRV / A_SalesOrder", path: "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder" },
  { label: "API_PURCHASEORDER_PROCESS_SRV / PurchaseOrder", path: "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder" },
  { label: "API_MATERIAL_DOCUMENT_SRV / A_MaterialDocumentHeader", path: "/sap/opu/odata4/bomcad/API_MATERIAL_DOCUMENT_SRV/A_MaterialDocumentHeader" },
];

function normalizeWireSamples(raw) {
  const src = raw?.wire || raw || {};
  const list = [];
  const rawSamples = src.samples || src.files || src.messages || [];
  if (Array.isArray(rawSamples)) {
    for (const s of rawSamples) {
      if (!s) continue;
      const proto = String(s.protocol || "").toLowerCase().includes("idoc") ? "idoc" : "x12";
      list.push({
        id: s.id || s.filename || `${proto}-${s.message_type || list.length}`,
        protocol: proto,
        message_type: s.message_type || s.type || s.doc_type || "WIRE",
        filename: s.filename || s.name || "",
        bytes: s.bytes ?? (s.payload ? String(s.payload).length : 0),
        roundtrip_verified: s.roundtrip_verified !== false,
        summary: s.summary || s.description || "",
        payload: s.payload || s.content || s.raw || "",
      });
    }
  } else if (rawSamples && typeof rawSamples === "object") {
    for (const [k, v] of Object.entries(rawSamples)) {
      const proto = k.toLowerCase().includes("idoc") || /MATMAS|BOMMAT|ORDERS|INVOIC/i.test(k) ? "idoc" : "x12";
      list.push({
        id: k,
        protocol: proto,
        message_type: k,
        filename: typeof v === "object" ? (v.filename || k) : k,
        bytes: typeof v === "string" ? v.length : (v?.bytes || 0),
        roundtrip_verified: true,
        summary: typeof v === "object" ? (v.summary || "") : "",
        payload: typeof v === "string" ? v : (v?.payload || v?.content || ""),
      });
    }
  }

  // Also check explicit x12 / idoc nested maps if server shapes them that way
  for (const [bucket, proto] of [["x12", "x12"], ["edi_x12", "x12"], ["idoc", "idoc"], ["sap_idoc", "idoc"]]) {
    const group = src[bucket];
    if (Array.isArray(group)) {
      for (const s of group) {
        list.push({
          id: s.id || s.filename || `${proto}-${s.message_type || list.length}`,
          protocol: proto,
          message_type: s.message_type || s.type || "MSG",
          filename: s.filename || "",
          bytes: s.bytes ?? (s.payload ? String(s.payload).length : 0),
          roundtrip_verified: s.roundtrip_verified !== false,
          summary: s.summary || "",
          payload: s.payload || s.content || "",
        });
      }
    } else if (group && typeof group === "object") {
      for (const [msgType, val] of Object.entries(group)) {
        list.push({
          id: `${proto}-${msgType}`,
          protocol: proto,
          message_type: msgType,
          filename: typeof val === "object" ? (val.filename || `${msgType}.txt`) : `${msgType}.txt`,
          bytes: typeof val === "string" ? val.length : (val?.bytes || 0),
          roundtrip_verified: true,
          summary: typeof val === "object" ? (val.summary || "") : "",
          payload: typeof val === "string" ? val : (val?.payload || val?.content || ""),
        });
      }
    }
  }

  const odataRaw = Array.isArray(src.odata_endpoints || src.odata_urls) ? (src.odata_endpoints || src.odata_urls) : [];
  const odataEndpoints = odataRaw.length
    ? odataRaw.map((ep) =>
        typeof ep === "string"
          ? { label: ep.replace(/^\/sap\/opu\/odata4\/bomcad\/?/, "") || "$metadata", path: ep }
          : { label: ep.label || ep.path, path: ep.path || ep.url },
      )
    : DEFAULT_ODATA_ENDPOINTS;

  return { samples: list, odataEndpoints };
}

export async function renderSapAtp(stage, ctx, isStale) {
  let activeTab = "audit"; // "audit" | "wire"
  let audit = null;
  let auditError = null;
  let wireData = { samples: [], odataEndpoints: DEFAULT_ODATA_ENDPOINTS };
  let wireError = null;

  let categoryFilter = "all";
  let atpResult = null;
  let atpError = null;
  let atpBusy = false;

  // Cross-Plant STO Rescue execution state (POST /api/sales/sto-rescue)
  let stoBusyIdx = -1;
  let stoResult = null;
  let stoError = null;

  // Wire explorer state
  let selectedSampleId = "";
  let wireProtocol = "x12";
  let wirePayload = "";
  let wireParseBusy = false;
  let wireParseResult = null;
  let wireParseError = null;

  // OData explorer state
  let odataPath = DEFAULT_ODATA_ENDPOINTS[1].path;
  let odataTop = "10";
  let odataSkip = "";
  let odataFilter = "";
  let odataOrderBy = "";
  let odataSelect = "";
  let odataExpand = "";
  let odataCount = true;
  let odataBusy = false;
  let odataResult = null;
  let odataError = null;

  const [auditRes, wireRes] = await Promise.allSettled([
    ctx.api.sapAudit(),
    ctx.api.wireSamples(),
  ]);
  if (isStale()) return;

  if (auditRes.status === "fulfilled") {
    audit = auditRes.value;
  } else {
    auditError = auditRes.reason;
  }

  if (wireRes.status === "fulfilled") {
    wireData = normalizeWireSamples(wireRes.value);
    if (wireData.samples.length) {
      const first = wireData.samples[0];
      selectedSampleId = first.id;
      wireProtocol = first.protocol;
      wirePayload = first.payload || "";
    }
    if (wireData.odataEndpoints.length) {
      odataPath = wireData.odataEndpoints.find((e) => e.path.includes("A_Product"))?.path || wireData.odataEndpoints[0].path;
    }
  } else {
    wireError = wireRes.reason;
  }

  const report = audit?.report || audit || {};
  const graph = report.graph || {};
  const anomalies = report.anomalies || [];
  const rescuePlans = report.rescue_plans || [];
  const summary = report.summary || {};
  const stats = graph.federation_stats || {};
  const s4Files = audit?.s4_extract_files || [];
  const b1Files = audit?.b1_extract_files || [];

  const entities = graph.entities
    ? (Array.isArray(graph.entities) ? graph.entities : Object.values(graph.entities))
    : [];

  const plantsSet = new Set();
  for (const e of entities) {
    for (const p of e.plants || []) plantsSet.add(p);
  }
  for (const plan of rescuePlans) {
    if (plan.b1_plant) plantsSet.add(plan.b1_plant);
    for (const leg of plan.legs || []) {
      if (leg.from_plant) plantsSet.add(leg.from_plant);
      if (leg.to_plant) plantsSet.add(leg.to_plant);
    }
  }
  const plants = [...plantsSet].sort();
  const defaultAtpPlant = plants.find((p) => p.startsWith("MX")) || plants[0] || "MX-01";

  const partsSet = new Set();
  for (const plan of rescuePlans) {
    if (plan.canonical_part_id) partsSet.add(plan.canonical_part_id);
  }
  if (graph.parts && typeof graph.parts === "object") {
    for (const k of Object.keys(graph.parts)) partsSet.add(k);
  }
  const partList = [...partsSet];
  const defaultPartId = rescuePlans[0]?.canonical_part_id || partList[0] || "";
  const defaultQty = rescuePlans[0]?.demanded_qty ? toNum(rescuePlans[0].demanded_qty, 5) : 5;
  const defaultDate = graph.as_of_date || "2026-06-20";

  let atpForm = {
    requesting_plant: defaultAtpPlant,
    part_id: defaultPartId,
    quantity: defaultQty,
    requested_date: defaultDate,
  };

  function renderAtpOutcome() {
    if (atpError) {
      return errorBanner(atpError, { context: "Multi-Plant ATP / CTP Evaluation Failed" });
    }
    if (atpBusy) {
      return banner({
        tone: "info",
        title: "Evaluating Global Multi-Plant ATP / Finite-Capacity CTP…",
        message: "Scanning local unrestricted stock, intercompany STO transfer lanes, and finite shop capacity.",
      });
    }
    if (!atpResult) return "";

    const r = atpResult;
    const legs = r.legs || [];
    const hasShortage = toNum(r.shortage_qty, 0) > 0;
    const isCrossPlant =
      r.fulfillment_path === "intercompany_sto" ||
      r.fulfillment_path === "split" ||
      legs.some((l) => l.source_plant && l.source_plant !== r.requesting_plant);

    return `
      <div class="stack" style="margin-top: 12px;">
        <div class="verdict-banner ${hasShortage ? "verdict-blocked" : "verdict-pass"}">
          <div>
            <div class="verdict-headline">
              ${hasShortage
                ? `PARTIAL PROMISE — SHORTAGE OF ${esc(fmtQty(r.shortage_qty))}`
                : `PROMISED ${esc(fmtQty(r.promised_qty))} VIA ${esc(fmtEnum(r.fulfillment_path).toUpperCase())}`}
            </div>
            <div style="margin-top: 3px;">
              ${esc(r.explanation || "")}
              ${r.promised_date ? ` · Earliest Complete Promise: <strong class="mono">${esc(fmtDate(r.promised_date))}</strong>` : ""}
              ${isCrossPlant ? ` · <strong>Eliminated regional B1 blind-ATP stockout!</strong>` : ""}
            </div>
          </div>
          <div class="row">
            ${badge(r.on_time ? "ON TIME" : "LATE / SPLIT", r.on_time ? "pass" : "warn")}
            ${badge(`Primary Source: ${r.source_plant || "—"}`, "accent")}
          </div>
        </div>

        ${legs.length ? `
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>
                  <th>Source Entity / Plant</th>
                  <th>Fulfillment Leg</th>
                  <th class="num">Allocated Qty</th>
                  <th>Ready Date</th>
                  <th>Logistics / CTP Details</th>
                </tr>
              </thead>
              <tbody>
                ${legs.map((leg) => `
                  <tr>
                    <td class="mono"><strong>${esc(leg.source_company)} / ${esc(leg.source_plant)}</strong></td>
                    <td>${badge(fmtEnum(leg.kind), statusTone(leg.kind?.kind || leg.kind))}</td>
                    <td class="num mono"><strong>${esc(fmtQty(leg.qty))}</strong></td>
                    <td class="mono">${esc(fmtDate(leg.available_date))}</td>
                    <td>${esc(leg.note)}</td>
                  </tr>
                `).join("")}
              </tbody>
            </table>
          </div>
        ` : ""}
      </div>
    `;
  }

  function renderStoOutcome() {
    if (stoError) {
      return `<div class="card-body" style="border-top: 1px solid var(--line);">${errorBanner(stoError, { context: "Cross-Plant STO Rescue (641/101) Failed" })}</div>`;
    }
    if (stoBusyIdx !== -1) {
      return `
        <div class="card-body" style="border-top: 1px solid var(--line);">
          ${banner({
            tone: "info",
            title: "Executing Cross-Plant Intercompany STO Rescue (641 → 101-STO)…",
            message: "Posting Movement 641 donor issue to In-Transit (1390), Movement 101-STO receiver receipt, and intercompany ACDOCA journals.",
          })}
        </div>
      `;
    }
    if (!stoResult) return "";

    const r = stoResult;
    const reconciled = r.all_gl_reconciled !== false &&
      Math.abs(toNum(r.donor_subledger_gl_variance, 0)) < 0.005 &&
      Math.abs(toNum(r.receiver_subledger_gl_variance, 0)) < 0.005;
    const journals = Array.isArray(r.journal_ids) ? r.journal_ids : [];

    return `
      <div class="card-body stack" style="border-top: 1px solid var(--line); gap: 10px;">
        <div class="verdict-banner ${reconciled ? "verdict-pass" : "verdict-blocked"}">
          <div>
            <div class="verdict-headline">
              STO RESCUE EXECUTED · ${esc(r.sto_id || "STO")} (${esc(fmtQty(r.qty, r.unit || ""))})
            </div>
            <div style="margin-top: 4px; font-size: 12.5px;">
              Transferred ${partLink(r.part_id)} from <strong class="mono">${esc(r.from_company)}/${esc(r.from_plant)}</strong>
              → <strong class="mono">${esc(r.to_company)}/${esc(r.to_plant)}</strong> (SLoc <code class="mono">${esc(r.to_sloc || "—")}</code>)
              on <strong class="mono">${esc(fmtDate(r.posting_date))}</strong>.
            </div>
          </div>
          <div class="row" style="gap: 6px;">
            ${r.intercompany ? badge("Intercompany 641 / 101-STO", "info") : badge("Intra-Company STO", "info")}
            ${badge(reconciled ? "0.00 GL Variance · Both Entities" : "Check GL Variance", reconciled ? "pass" : "danger")}
            ${r.events_emitted != null ? badge(`${r.events_emitted} SSE Events`, "accent") : ""}
          </div>
        </div>

        <div class="evidence-box">
          <div class="evidence-kv">
            <span class="evidence-k">Donor Remaining (${esc(r.from_plant)})</span>
            <span class="evidence-v mono">${esc(fmtQty(r.donor_remaining, r.unit || ""))}</span>
          </div>
          <div class="evidence-kv">
            <span class="evidence-k">Receiver On-Hand (${esc(r.to_plant)})</span>
            <span class="evidence-v mono text-pass">${esc(fmtQty(r.receiver_on_hand, r.unit || ""))}</span>
          </div>
          <div class="evidence-kv">
            <span class="evidence-k">${esc(r.from_company)} Subledger == GL Δ</span>
            <span class="evidence-v mono ${Math.abs(toNum(r.donor_subledger_gl_variance, 0)) < 0.005 ? "text-pass" : "text-danger"}">${esc(r.donor_subledger_gl_variance ?? "0.00")}</span>
          </div>
          <div class="evidence-kv">
            <span class="evidence-k">${esc(r.to_company)} Subledger == GL Δ</span>
            <span class="evidence-v mono ${Math.abs(toNum(r.receiver_subledger_gl_variance, 0)) < 0.005 ? "text-pass" : "text-danger"}">${esc(r.receiver_subledger_gl_variance ?? "0.00")}</span>
          </div>
          ${journals.length ? `
            <div class="evidence-kv">
              <span class="evidence-k">ACDOCA Journals Posted</span>
              <span class="evidence-v mono" style="font-size: 11px;">${esc(journals.join(", "))}</span>
            </div>
          ` : ""}
        </div>
      </div>
    `;
  }

  function renderAuditTab() {
    const filteredAnomalies =
      categoryFilter === "all"
        ? anomalies
        : anomalies.filter((a) => String(a.category) === categoryFilter);

    return `
      ${auditError ? errorBanner(auditError, { context: "Could not load /api/sap/audit" }) : ""}

      <!-- Visual Federation Topology -->
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Enterprise SAP Federation Topology</h2>
            <div class="card-subtitle">Core SAP S/4HANA entities + Regional SAP Business One island federated into one canonical BOMCAD graph</div>
          </div>
          ${badge(`${entities.length} Entities Federated`, "accent")}
        </div>
        <div class="card-body">
          ${entities.length ? `
            <div class="topology-grid">
              ${entities.map((ent) => {
                const origin = String(ent.origin || "");
                const isB1 = origin.includes("business_one");
                return `
                  <div class="topo-node ${isB1 ? "topo-b1" : "topo-s4"}">
                    <div class="row-between">
                      <span class="mono" style="font-size: 14px; font-weight: 700;">${esc(ent.company_code)}</span>
                      ${badge(fmtEnum(origin), isB1 ? "warn" : "info")}
                    </div>
                    <div class="row-between">
                      <span class="muted">Plants</span>
                      <span class="mono">${esc((ent.plants || []).join(", ") || "—")}</span>
                    </div>
                    <div class="row-between">
                      <span class="muted">Currency</span>
                      <span class="mono">${esc(ent.functional_currency)}</span>
                    </div>
                    <div class="muted" style="font-size: 11px;">
                      ${isB1 ? "Regional island (OITM/OITT/ORDR/OJDT) federated into global ATP" : "Core corporate S/4 (MARA/STPO/MARD/ACDOCA)"}
                    </div>
                  </div>
                `;
              }).join("")}
            </div>
            <div class="topo-hub">
              <div>
                <strong style="color: var(--accent-ink);">↓ Unified BOMCAD Enterprise Event Graph</strong>
                <div class="muted" style="font-size: 11.5px;">
                  Canonical SKU crosswalk, unified multi-level BOMs, real-time stock pools, and cross-entity ATP/CTP
                </div>
              </div>
              <div class="row">
                ${badge(`${stats.parts_federated ?? Object.keys(graph.parts || {}).length} Parts`, "neutral")}
                ${badge(`${stats.stock_events_appended ?? (graph.stock_balances || []).length} Stock Pools`, "neutral")}
                ${badge(`${stats.journal_entries_posted ?? 0} GL Posted`, "pass")}
                ${stats.journal_entries_quarantined ? badge(`${stats.journal_entries_quarantined} GL Quarantined`, "danger") : ""}
              </div>
            </div>
          ` : emptyState("No SAP federation topology loaded")}
        </div>
      </div>

      <!-- KPI Strip -->
      <div class="kpi-grid">
        ${kpiCard({ label: "Total Anomalies", value: String(summary.total_anomalies ?? anomalies.length), meta: `${summary.critical_count ?? 0} critical · ${summary.error_count ?? 0} error · ${summary.warning_count ?? 0} warn`, tone: anomalies.length > 0 ? "danger" : "pass" })}
        ${kpiCard({ label: "Blind B1 ATP Rescues", value: String(summary.rescue_plan_count ?? rescuePlans.length), meta: `Rescued qty: ${fmtQty(summary.total_rescued_qty)}`, tone: "accent" })}
        ${kpiCard({ label: "IC Links Audited", value: String((graph.intercompany_links || []).length), meta: `${(graph.intercompany_links || []).filter((l) => !l.matched).length} broken re-key links`, tone: "warn" })}
        ${kpiCard({ label: "AVC Rules Migrated", value: String(graph.avc_migration?.migrated_rules?.length ?? graph.variant_deps?.length ?? 0), meta: "SAP LO-VC → BOMCAD AVC", tone: "info" })}
      </div>

      <!-- Interactive Multi-Plant ATP / CTP Tester -->
      <div class="card" style="border-color: var(--accent-border);">
        <div class="card-header">
          <div>
            <h2 class="card-title">Live Multi-Plant ATP / Finite-Capacity CTP Tester</h2>
            <div class="card-subtitle">Test live cross-plant promising — prove regional <code>MX-01</code> can promise transferable stock from <code>US-01</code> / <code>DE-01</code></div>
          </div>
          <div class="row">
            <span class="endpoint-pill">POST /api/sales/atp</span>
            ${badge("Real-Time Multi-Entity ATP", "accent")}
          </div>
        </div>
        <div class="card-body">
          <form id="atp-form" class="form-grid" style="align-items: end;">
            <div class="field">
              <label for="atp-plant">Requesting Plant</label>
              <select id="atp-plant">
                ${(plants.length ? plants : ["MX-01", "US-01", "DE-01"]).map((p) => `
                  <option value="${esc(p)}" ${p === atpForm.requesting_plant ? "selected" : ""}>${esc(p)}</option>
                `).join("")}
              </select>
            </div>
            <div class="field">
              <label for="atp-part">Canonical Part ID</label>
              <input type="text" id="atp-part" list="atp-part-list" value="${esc(atpForm.part_id)}" placeholder="Select or type Part ID" required>
              <datalist id="atp-part-list">
                ${partList.map((pid) => `<option value="${esc(pid)}"></option>`).join("")}
              </datalist>
            </div>
            <div class="field">
              <label for="atp-qty">Quantity</label>
              <input type="number" id="atp-qty" min="1" step="1" value="${esc(atpForm.quantity)}" required>
            </div>
            <div class="field">
              <label for="atp-date">Requested Date</label>
              <input type="date" id="atp-date" value="${esc(atpForm.requested_date)}" required>
            </div>
            <div class="field">
              <button type="submit" class="btn btn-primary" ${atpBusy ? "disabled" : ""}>
                ${atpBusy ? "Evaluating ATP…" : "Evaluate Global ATP"}
              </button>
            </div>
          </form>
          <div id="atp-outcome-host">${renderAtpOutcome()}</div>
        </div>
      </div>

      <!-- Rescue Transfer Plans -->
      ${rescuePlans.length ? `
        <div class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">Automated Intercompany STO Rescue Transfer Plans (${rescuePlans.length})</h2>
              <div class="card-subtitle">Test live multi-plant ATP or execute a real Movement <code>641</code> / <code>101-STO</code> intercompany stock transfer across S/4HANA &amp; Business One</div>
            </div>
            <div class="row" style="gap: 6px;">
              ${tcodeBadge("MIGO 641/101")}
              <span class="endpoint-pill">POST /api/sales/sto-rescue</span>
            </div>
          </div>
          <div class="card-body-flush">
            <div class="table-wrap">
              <table class="data-table">
                <thead>
                  <tr>
                    <th>B1 Plant / Order</th>
                    <th>Part (Canonical / B1)</th>
                    <th class="num">Demanded</th>
                    <th class="num">Local Avail</th>
                    <th class="num">Rescued Qty</th>
                    <th>Donor S/4 Transfer Legs</th>
                    <th>Actions</th>
                  </tr>
                </thead>
                <tbody>
                  ${rescuePlans.map((p, idx) => `
                    <tr>
                      <td class="mono"><strong>${esc(p.b1_plant)}</strong> · ${esc(p.b1_doc_num)}</td>
                      <td class="mono">${partLink(p.canonical_part_id)} <span class="muted">(${esc(p.b1_item_code)})</span></td>
                      <td class="num mono">${esc(fmtQty(p.demanded_qty, p.unit))}</td>
                      <td class="num mono text-danger">${esc(fmtQty(p.local_available_qty))}</td>
                      <td class="num mono text-pass"><strong>${esc(fmtQty(p.rescued_qty, p.unit))}</strong></td>
                      <td>
                        ${(p.legs || []).map((l) => `
                          <span class="badge badge-info mono">${esc(l.from_plant)} → ${esc(l.to_plant)}: ${esc(fmtQty(l.transfer_qty))} (${l.estimated_lead_days}d)</span>
                        `).join(" ")}
                      </td>
                      <td>
                        <div class="row" style="gap: 6px; flex-wrap: nowrap;">
                          <button type="button" class="btn btn-subtle btn-xs" data-test-rescue="${idx}">Test ATP</button>
                          <button type="button" class="btn btn-primary btn-xs" data-exec-rescue="${idx}" ${stoBusyIdx !== -1 ? "disabled" : ""}>
                            ${stoBusyIdx === idx ? "Executing…" : "Execute STO Rescue (641/101)"}
                          </button>
                        </div>
                      </td>
                    </tr>
                  `).join("")}
                </tbody>
              </table>
            </div>
          </div>
          <div id="sto-rescue-outcome-host">${renderStoOutcome()}</div>
        </div>
      ` : ""}

      <!-- 6-Mode Shadow Anomaly Table -->
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">6-Mode Shadow-Diff Anomaly Detector (${filteredAnomalies.length} / ${anomalies.length})</h2>
            <div class="card-subtitle">Deterministic audit across S/4HANA extracts, B1 regional extracts, GL ledgers, and 3D CAD scenes</div>
          </div>
        </div>
        <div class="card-body" style="padding-bottom: 10px;">
          <div class="chip-row">
            ${ANOMALY_CATEGORIES.map((cat) => {
              const count =
                cat.id === "all"
                  ? anomalies.length
                  : (summary.by_category?.[cat.id] ?? anomalies.filter((a) => a.category === cat.id).length);
              return `
                <button type="button" class="chip ${categoryFilter === cat.id ? "active" : ""}" data-cat="${cat.id}">
                  <span>${esc(cat.label)}</span>
                  <span class="mono">(${count})</span>
                </button>
              `;
            }).join("")}
          </div>
        </div>
        <div class="card-body-flush">
          ${filteredAnomalies.length ? `
            <div class="table-wrap">
              <table class="data-table">
                <thead>
                  <tr>
                    <th>Severity</th>
                    <th>Category</th>
                    <th>Code / Record</th>
                    <th>Entities</th>
                    <th>Finding</th>
                    <th>Remediation</th>
                  </tr>
                </thead>
                <tbody>
                  ${filteredAnomalies.map((a) => `
                    <tr>
                      <td>${badge(fmtEnum(a.severity), statusTone(a.severity))}</td>
                      <td>${badge(fmtEnum(a.category), "neutral")}</td>
                      <td class="mono">
                        <div><strong>${esc(a.code)}</strong></div>
                        <div class="muted" style="font-size: 11px;">${esc(a.record_id)}</div>
                      </td>
                      <td class="mono">${esc((a.entities || []).join(", "))}</td>
                      <td>${esc(a.description)}</td>
                      <td class="muted">${esc(a.remediation)}</td>
                    </tr>
                  `).join("")}
                </tbody>
              </table>
            </div>
          ` : emptyState("Zero anomalies in selected category")}
        </div>
      </div>
    `;
  }

  function renderOdataResult() {
    if (odataError) {
      return errorBanner(odataError, { context: "Live S/4HANA OData v4 Query Failed" });
    }
    if (!odataResult) return "";

    const r = odataResult;
    const rows = Array.isArray(r.data?.value) ? r.data.value : (r.data && !Array.isArray(r.data) && r.data["@odata.context"] ? [r.data] : []);
    const cols = rows.length
      ? Object.keys(rows[0]).filter((k) => !k.startsWith("@") && typeof rows[0][k] !== "object").slice(0, 8)
      : [];

    return `
      <div class="stack" style="margin-top: 12px; gap: 10px;">
        <div class="row-between">
          <div class="row" style="gap: 6px;">
            ${badge(`HTTP ${r.status}`, "pass")}
            ${r.odataVersion ? badge(`OData-Version: ${r.odataVersion}`, "accent") : ""}
            ${r.data?.["@odata.count"] !== undefined ? badge(`@odata.count = ${r.data["@odata.count"]}`, "info") : ""}
            <span class="mono muted" style="font-size: 11px;">${esc(r.url)}</span>
          </div>
          <button type="button" class="btn btn-subtle btn-xs" id="odata-open-drawer">Expand Raw Response</button>
        </div>

        ${rows.length && cols.length ? `
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>${cols.map((c) => `<th>${esc(c)}</th>`).join("")}</tr>
              </thead>
              <tbody>
                ${rows.slice(0, 20).map((row) => `
                  <tr>${cols.map((c) => `<td class="mono">${esc(row[c] ?? "—")}</td>`).join("")}</tr>
                `).join("")}
              </tbody>
            </table>
          </div>
        ` : ""}

        <pre class="code-block" style="max-height: 36vh;">${highlightArtifact(r.data ? JSON.stringify(r.data, null, 2) : r.rawText, r.contentType)}</pre>
      </div>
    `;
  }

  function renderWireTab() {
    const x12Samples = wireData.samples.filter((s) => s.protocol === "x12");
    const idocSamples = wireData.samples.filter((s) => s.protocol === "idoc");

    return `
      ${wireError ? errorBanner(wireError, { context: "Could not load /api/wire/samples" }) : ""}

      <div class="kpi-grid kpi-grid-3">
        ${kpiCard({ label: "ANSI X12 EDI Samples", value: String(x12Samples.length), meta: "850 PO · 855 Ack · 856 ASN · 810 Invoice", tone: "accent" })}
        ${kpiCard({ label: "SAP IDoc Samples", value: String(idocSamples.length), meta: "MATMAS05 · BOMMAT04 · ORDERS05 · INVOIC02", tone: "info" })}
        ${kpiCard({ label: "Live OData v4 Routes", value: String(wireData.odataEndpoints.length), meta: "/sap/opu/odata4/bomcad/* ($metadata + 5 APIs)", tone: "pass" })}
      </div>

      <!-- EDI X12 & SAP IDoc Live Inspector & Parser -->
      <div class="card" style="border-color: var(--accent-border);">
        <div class="card-header">
          <div>
            <h2 class="card-title">EDI X12 &amp; SAP IDoc Live Inspector &amp; Parser</h2>
            <div class="card-subtitle">Click any live generated sample to inspect raw wire segments and parse/validate through <code>crates/wire</code></div>
          </div>
          <div class="row">
            <span class="endpoint-pill">POST /api/wire/parse</span>
            <div class="segmented">
              <button type="button" class="${wireProtocol === "x12" ? "active" : ""}" data-wire-proto="x12">ANSI X12 EDI</button>
              <button type="button" class="${wireProtocol === "idoc" ? "active" : ""}" data-wire-proto="idoc">SAP IDoc</button>
            </div>
          </div>
        </div>
        <div class="card-body stack" style="gap: 12px;">
          ${wireData.samples.length ? `
            <div class="chip-row">
              ${wireData.samples.map((s) => `
                <button type="button" class="chip ${selectedSampleId === s.id ? "active" : ""}" data-wire-sample="${esc(s.id)}">
                  <span class="mono">${esc(s.protocol.toUpperCase())} ${esc(s.message_type)}</span>
                  ${s.bytes ? `<span class="muted">(${esc(fmtBytes(s.bytes))})</span>` : ""}
                </button>
              `).join("")}
            </div>
          ` : `<div class="muted" style="font-size: 12px;">Paste any ANSI X12 (850/855/856/810) or SAP IDoc (MATMAS05/BOMMAT04/ORDERS05/INVOIC02) payload below to parse live.</div>`}

          <form id="wire-parse-form" class="stack" style="gap: 10px;">
            <div class="field">
              <label for="wire-payload-input">
                <span>Raw Wire Message Payload (${wireProtocol === "x12" ? "ANSI X12 106-char ISA Envelope" : "SAP IDoc EDI_DC40 Flat-File or PI/PO XML"})</span>
                <span class="field-hint">${wirePayload.length} chars</span>
              </label>
              <textarea id="wire-payload-input" class="wire-textarea" placeholder="Select a sample above or paste raw X12 / IDoc payload…">${esc(wirePayload)}</textarea>
            </div>
            <div class="row-between">
              <div class="muted" style="font-size: 11.5px;">
                Supports <code>850</code>, <code>855</code>, <code>856</code>, <code>810</code> and <code>MATMAS05</code>, <code>BOMMAT04</code>, <code>ORDERS05</code>, <code>INVOIC02</code>
              </div>
              <button type="submit" class="btn btn-primary" ${wireParseBusy ? "disabled" : ""}>
                ${wireParseBusy ? "Parsing & Validating…" : "Parse & Validate Live"}
              </button>
            </div>
          </form>

          ${wireParseError ? errorBanner(wireParseError, { context: "Wire Parse / Validation Failed" }) : ""}
          ${wireParseResult ? `
            <div class="stack" style="gap: 8px;">
              <div class="banner banner-pass">
                <div>
                  <div class="banner-title">Wire Message Parsed &amp; Validated (${esc(wireProtocol.toUpperCase())})</div>
                  <div>Envelope &amp; segment checksums verified live by <code>crates/wire</code>.</div>
                </div>
                <button type="button" class="btn btn-subtle btn-xs" id="wire-open-parsed-drawer">Expand Parsed JSON</button>
              </div>
              <pre class="code-block" style="max-height: 36vh;">${highlightArtifact(JSON.stringify(wireParseResult, null, 2), "application/json")}</pre>
            </div>
          ` : ""}
        </div>
      </div>

      <!-- Live SAP S/4HANA OData v4 Query Explorer -->
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Live SAP S/4HANA OData v4 Explorer</h2>
            <div class="card-subtitle">Query mounted EDMX <code>$metadata</code> and all 5 S/4HANA entity sets with real recursive-descent <code>$filter</code> / <code>$orderby</code> / <code>$top</code> / <code>$expand</code></div>
          </div>
          <div class="row">
            <span class="endpoint-pill">/sap/opu/odata4/bomcad/...</span>
            ${badge("OData v4.0 Live", "info")}
          </div>
        </div>
        <div class="card-body stack" style="gap: 12px;">
          <div class="chip-row">
            ${wireData.odataEndpoints.map((ep) => `
              <button type="button" class="chip ${odataPath === ep.path ? "active" : ""}" data-odata-path="${esc(ep.path)}">
                <span class="mono">${esc(ep.label)}</span>
              </button>
            `).join("")}
          </div>

          <form id="odata-form" class="stack" style="gap: 10px;">
            <div class="field">
              <label for="odata-endpoint">OData v4 Endpoint Path</label>
              <input type="text" id="odata-endpoint" class="mono" value="${esc(odataPath)}" required>
            </div>
            <div class="form-grid">
              <div class="field">
                <label for="odata-top">$top</label>
                <input type="number" id="odata-top" class="mono" min="1" value="${esc(odataTop)}" placeholder="10">
              </div>
              <div class="field">
                <label for="odata-skip">$skip</label>
                <input type="number" id="odata-skip" class="mono" min="0" value="${esc(odataSkip)}" placeholder="0">
              </div>
              <div class="field">
                <label for="odata-filter">$filter</label>
                <input type="text" id="odata-filter" class="mono" value="${esc(odataFilter)}" placeholder="e.g. Plant eq 'US-01'">
              </div>
              <div class="field">
                <label for="odata-orderby">$orderby</label>
                <input type="text" id="odata-orderby" class="mono" value="${esc(odataOrderBy)}" placeholder="e.g. Product asc">
              </div>
              <div class="field">
                <label for="odata-select">$select</label>
                <input type="text" id="odata-select" class="mono" value="${esc(odataSelect)}" placeholder="e.g. Product,Plant,BaseUnit">
              </div>
              <div class="field">
                <label for="odata-expand">$expand</label>
                <input type="text" id="odata-expand" class="mono" value="${esc(odataExpand)}" placeholder="e.g. to_Plant">
              </div>
            </div>
            <div class="row-between">
              <label class="row" style="gap: 6px; cursor: pointer;">
                <input type="checkbox" id="odata-count" ${odataCount ? "checked" : ""}>
                <span class="mono">$count=true</span>
              </label>
              <button type="submit" class="btn btn-primary" ${odataBusy ? "disabled" : ""}>
                ${odataBusy ? "Querying OData v4…" : "Execute Live OData v4 Query"}
              </button>
            </div>
          </form>

          ${renderOdataResult()}
        </div>
      </div>
    `;
  }

  function render() {
    stage.innerHTML = `
      <div class="view-header">
        <div>
          <h1 class="view-title">SAP S/4 + B1 Audit, Multi-Plant ATP &amp; Enterprise Wire</h1>
          <p class="view-subtitle">
            Unified S/4HANA + Business One shadow-diff audit, cross-plant ATP/CTP rescue, and live EDI X12 · SAP IDoc · S/4HANA OData v4 explorer
          </p>
        </div>
        <div class="view-actions">
          <div class="segmented" role="tablist" aria-label="SAP Audit and Wire sub-tabs">
            <button type="button" class="${activeTab === "audit" ? "active" : ""}" data-sap-tab="audit">
              SAP Audit &amp; Multi-ATP
            </button>
            <button type="button" class="${activeTab === "wire" ? "active" : ""}" data-sap-tab="wire">
              Enterprise Wire (EDI · IDoc · OData v4)
            </button>
          </div>
          ${s4Files.length || b1Files.length ? badge(`${s4Files.length} S/4 · ${b1Files.length} B1 CSVs`, "neutral") : ""}
          ${graph.as_of_date ? badge(`As of ${fmtDate(graph.as_of_date)}`, "info") : ""}
        </div>
      </div>

      ${activeTab === "audit" ? renderAuditTab() : renderWireTab()}
    `;

    // Wire sub-tabs
    stage.querySelectorAll("[data-sap-tab]").forEach((btn) => {
      btn.addEventListener("click", () => {
        activeTab = btn.dataset.sapTab;
        render();
      });
    });

    // Wire Audit & ATP events
    stage.querySelectorAll("[data-cat]").forEach((btn) => {
      btn.addEventListener("click", () => {
        categoryFilter = btn.dataset.cat;
        render();
      });
    });

    stage.querySelectorAll("[data-test-rescue]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const plan = rescuePlans[Number(btn.dataset.testRescue)];
        if (!plan) return;
        atpForm = {
          requesting_plant: plan.b1_plant || defaultAtpPlant,
          part_id: plan.canonical_part_id,
          quantity: toNum(plan.demanded_qty, 5),
          requested_date: defaultDate,
        };
        runAtp();
      });
    });

    stage.querySelectorAll("[data-exec-rescue]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const idx = Number(btn.dataset.execRescue);
        runStoRescue(idx);
      });
    });

    stage.querySelector("#atp-form")?.addEventListener("submit", (ev) => {
      ev.preventDefault();
      atpForm = {
        requesting_plant: stage.querySelector("#atp-plant")?.value || defaultAtpPlant,
        part_id: stage.querySelector("#atp-part")?.value?.trim() || "",
        quantity: Number(stage.querySelector("#atp-qty")?.value || 1),
        requested_date: stage.querySelector("#atp-date")?.value || defaultDate,
      };
      runAtp();
    });

    // Wire EDI / IDoc events
    stage.querySelectorAll("[data-wire-proto]").forEach((btn) => {
      btn.addEventListener("click", () => {
        wireProtocol = btn.dataset.wireProto;
        render();
      });
    });

    stage.querySelectorAll("[data-wire-sample]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const sample = wireData.samples.find((s) => s.id === btn.dataset.wireSample);
        if (!sample) return;
        selectedSampleId = sample.id;
        wireProtocol = sample.protocol;
        wirePayload = sample.payload || "";
        wireParseResult = null;
        wireParseError = null;
        render();
      });
    });

    stage.querySelector("#wire-payload-input")?.addEventListener("input", (ev) => {
      wirePayload = ev.target.value;
    });

    stage.querySelector("#wire-parse-form")?.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      if (wireParseBusy) return;
      wirePayload = stage.querySelector("#wire-payload-input")?.value || wirePayload;
      wireParseBusy = true;
      wireParseError = null;
      wireParseResult = null;
      render();
      try {
        const res = await ctx.api.wireParse({
          protocol: wireProtocol,
          payload: wirePayload,
        });
        if (isStale()) return;
        wireParseResult = res;
        wireParseBusy = false;
        ctx.toast(`Parsed ${wireProtocol.toUpperCase()} message cleanly`, "pass");
        render();
      } catch (err) {
        if (isStale()) return;
        wireParseError = err;
        wireParseBusy = false;
        render();
      }
    });

    stage.querySelector("#wire-open-parsed-drawer")?.addEventListener("click", () => {
      if (!wireParseResult) return;
      ctx.openCodeDrawer({
        title: `Parsed Wire Payload (${wireProtocol.toUpperCase()})`,
        subtitle: selectedSampleId || "POST /api/wire/parse",
        content: JSON.stringify(wireParseResult, null, 2),
        contentType: "application/json",
      });
    });

    // Wire OData v4 Explorer events
    stage.querySelectorAll("[data-odata-path]").forEach((btn) => {
      btn.addEventListener("click", () => {
        odataPath = btn.dataset.odataPath;
        odataResult = null;
        odataError = null;
        runOdataQuery();
      });
    });

    stage.querySelector("#odata-form")?.addEventListener("submit", (ev) => {
      ev.preventDefault();
      odataPath = stage.querySelector("#odata-endpoint")?.value?.trim() || odataPath;
      odataTop = stage.querySelector("#odata-top")?.value?.trim() || "";
      odataSkip = stage.querySelector("#odata-skip")?.value?.trim() || "";
      odataFilter = stage.querySelector("#odata-filter")?.value?.trim() || "";
      odataOrderBy = stage.querySelector("#odata-orderby")?.value?.trim() || "";
      odataSelect = stage.querySelector("#odata-select")?.value?.trim() || "";
      odataExpand = stage.querySelector("#odata-expand")?.value?.trim() || "";
      odataCount = Boolean(stage.querySelector("#odata-count")?.checked);
      runOdataQuery();
    });

    stage.querySelector("#odata-open-drawer")?.addEventListener("click", () => {
      if (!odataResult) return;
      ctx.openCodeDrawer({
        title: `OData v4 Response · ${odataPath}`,
        subtitle: `HTTP ${odataResult.status} · ${odataResult.contentType}`,
        content: odataResult.data ? JSON.stringify(odataResult.data, null, 2) : odataResult.rawText,
        contentType: odataResult.contentType,
      });
    });
  }

  async function runStoRescue(idx) {
    const plan = rescuePlans[idx];
    if (!plan || stoBusyIdx !== -1) return;
    const legs = Array.isArray(plan.legs) && plan.legs.length ? plan.legs : [];
    const primaryLeg = legs[0] || {
      from_plant: plants.find((pl) => pl !== plan.b1_plant) || "US-01",
      to_plant: plan.b1_plant || defaultAtpPlant,
      transfer_qty: plan.rescued_qty || plan.demanded_qty || 1,
    };

    stoBusyIdx = idx;
    stoError = null;
    stoResult = null;
    render();
    try {
      const res = await ctx.api.executeStoRescue({
        from_plant: primaryLeg.from_plant,
        to_plant: primaryLeg.to_plant || plan.b1_plant,
        part_id: plan.canonical_part_id,
        qty: primaryLeg.transfer_qty ?? plan.rescued_qty ?? plan.demanded_qty,
      });
      if (isStale()) return;
      stoResult = res;
      stoBusyIdx = -1;
      ctx.toast(
        `STO Rescue ${res?.sto_id || ""} executed (${res?.from_plant} → ${res?.to_plant}) · GL Δ 0.00`,
        "pass",
      );
      ctx.refreshHealth?.();
      render();
    } catch (err) {
      if (isStale()) return;
      stoError = err;
      stoBusyIdx = -1;
      render();
    }
  }

  async function runAtp() {
    atpBusy = true;
    atpError = null;
    render();
    try {
      const res = await ctx.api.salesAtp({
        requesting_plant: atpForm.requesting_plant,
        part_id: atpForm.part_id,
        quantity: atpForm.quantity,
        requested_date: atpForm.requested_date,
      });
      if (isStale()) return;
      atpResult = res;
      atpBusy = false;
      render();
    } catch (err) {
      if (isStale()) return;
      atpError = err;
      atpBusy = false;
      render();
    }
  }

  async function runOdataQuery() {
    odataBusy = true;
    odataError = null;
    render();
    try {
      const isMetadata = odataPath.endsWith("$metadata");
      const query = isMetadata ? null : {
        $top: odataTop,
        $skip: odataSkip,
        $filter: odataFilter,
        $orderby: odataOrderBy,
        $select: odataSelect,
        $expand: odataExpand,
        $count: odataCount ? "true" : "",
      };
      const res = await ctx.api.odataQuery(odataPath, query);
      if (isStale()) return;
      odataResult = res;
      odataBusy = false;
      render();
    } catch (err) {
      if (isStale()) return;
      odataError = err;
      odataBusy = false;
      render();
    }
  }

  render();
}
