// View 12: Agentic Copilots & Human Approval Queue
// Live endpoints:
//   GET  /api/copilots/queue
//   POST /api/copilots/run/shortage
//   POST /api/copilots/run/invoice-match
//   POST /api/copilots/run/sap-repair
//   POST /api/copilots/proposals/{id}/approve
//   POST /api/copilots/proposals/{id}/reject
//   POST /api/copilots/proposals/{id}/execute

import {
  esc,
  fmtDate,
  fmtEnum,
  fmtMm,
  fmtMm3,
  fmtMoney,
  fmtQty,
  toNum,
} from "../lib/format.js";
import {
  badge,
  banner,
  emptyState,
  errorBanner,
  kpiCard,
  statusTone,
} from "../lib/ui.js";

const STATUS_FILTERS = [
  { id: "ALL", label: "All" },
  { id: "PendingApproval", label: "Pending Approval" },
  { id: "Approved", label: "Approved" },
  { id: "Executed", label: "Executed" },
  { id: "Rejected", label: "Rejected" },
];

function canonicalStatus(raw) {
  const s = String(raw || "").toLowerCase().replace(/[^a-z]/g, "");
  if (s === "pendingapproval" || s === "pending") return "PendingApproval";
  if (s === "approved") return "Approved";
  if (s === "executed") return "Executed";
  if (s === "rejected") return "Rejected";
  return String(raw || "PendingApproval");
}

function normalizeRoleId(role) {
  const s = String(role || "").toLowerCase().replace(/[^a-z]/g, "");
  if (s === "salesrep") return "sales";
  if (s === "warehouseoperator") return "warehouse";
  if (s === "shopflooroperator") return "shop_floor";
  if (s === "qualityinspector") return "quality";
  return s;
}

function roleCanApprove(activeRole, requiredRoles = []) {
  const cur = normalizeRoleId(activeRole);
  if (cur === "agent") return false;
  if (cur === "admin") return true;
  return requiredRoles.some((r) => normalizeRoleId(r) === cur);
}

function normalizeQueue(raw) {
  if (Array.isArray(raw)) {
    return { proposals: raw, summary: null };
  }
  const proposals = Array.isArray(raw?.proposals)
    ? raw.proposals
    : Array.isArray(raw?.queue)
      ? raw.queue
      : Array.isArray(raw?.items)
        ? raw.items
        : [];
  return {
    proposals,
    summary: raw?.summary || null,
  };
}

function renderEvidenceFields(prop) {
  const ap = prop.action_payload || {};
  const ev = (prop.evidence && typeof prop.evidence === "object") ? prop.evidence : {};
  const action = String(ap.action || "");
  const pairs = [];

  if (action === "approved_substitute_swap") {
    pairs.push(["Substitute Swap", `${ap.original_part_id || "—"} → ${ap.substitute_part_id || "—"}`]);
    pairs.push(["3D Clearance Gap", fmtMm(ap.measured_min_gap_mm)]);
    pairs.push(["3D Interference", fmtMm3(ap.measured_interference_mm3 ?? 0)]);
    pairs.push(["Delivery Recovery", `${ap.delivery_recovery_days ?? 0} days`]);
    pairs.push(["Cost Delta", String(ap.cost_delta ?? "0")]);
  } else if (action === "draft_po") {
    pairs.push(["Draft PO", ap.po_id || "—"]);
    pairs.push(["Vendor / Part", `${ap.vendor_id || "—"} · ${ap.part_id || "—"}`]);
    pairs.push(["Qty & Price", `${fmtQty(ap.quantity, ap.unit)} @ ${fmtMoney(ap.unit_price, ap.currency)}`]);
    pairs.push(["Needed By", `${fmtDate(ap.needed_by)} (${ap.lead_days ?? "—"}d${ap.expedite ? " EXPEDITE" : ""})`]);
  } else if (action === "intercompany_sto") {
    pairs.push(["Intercompany STO", ap.sto_id || "—"]);
    pairs.push(["Transfer Lane", `${ap.from_company}/${ap.from_plant} → ${ap.to_company}/${ap.to_plant}`]);
    pairs.push(["Part & Qty", `${ap.part_id || "—"} · ${fmtQty(ap.quantity, ap.unit)}`]);
    pairs.push(["Transit / Cost", `${ap.estimated_lead_days ?? "—"}d · ${fmtMoney(ap.transfer_cost_per_unit, ap.currency)}/u`]);
  } else if (action === "post_ap_invoice") {
    pairs.push(["Invoice / PO", `${ap.invoice_id || "—"} ↔ ${ap.po_id || "—"}`]);
    pairs.push(["Wire Format", ap.format || "—"]);
    pairs.push(["Invoice Total", fmtMoney(ap.total_invoice_amount)]);
    pairs.push(["GR/IR / PPV", `${fmtMoney(ap.total_gr_ir_amount)} · PPV ${fmtMoney(ap.total_ppv)}`]);
    if (ap.fiscal_uuid) pairs.push(["Fiscal UUID", ap.fiscal_uuid]);
  } else if (action === "block_invoice_exception") {
    pairs.push(["Blocked Invoice", ap.invoice_id || "—"]);
    pairs.push(["Format / Schema", `${ap.format || "—"} · ${ap.schema_valid ? "Schema VALID" : "Schema INVALID"}`]);
    pairs.push(["Block Reasons", (ap.match_block_reasons || ap.schema_errors || []).slice(0, 2).join("; ") || "Exception raised"]);
    pairs.push(["Discrepancies", `${(ap.line_discrepancies || []).length} line discrepancy(ies)`]);
  } else if (action === "fix_sap_uom") {
    pairs.push(["SAP Target", `${fmtEnum(ap.target_system)} · ${ap.table || ""}`]);
    pairs.push(["Record / Part", `${ap.record_key || ""} · ${ap.part_id || ""}`]);
    pairs.push(["UoM Repair", `${ap.invalid_uom || "?"} → ${ap.standardized_uom || "?"}`]);
  } else if (action === "break_sap_bom_cycle") {
    pairs.push(["SAP Target", fmtEnum(ap.target_system)]);
    pairs.push(["Cycle Path", (ap.cycle_path || []).join(" → ") || "—"]);
    pairs.push(["Break Edge", `${ap.edge_parent || ""} ↛ ${ap.edge_child || ""}`]);
  } else if (action === "align_intercompany_price") {
    pairs.push(["IC Docs", `B1 ${ap.b1_po_doc_num || ""} ↔ S/4 ${ap.s4_so_vbeln || ""}`]);
    pairs.push(["Price Alignment", `${fmtMoney(ap.current_b1_unit_price, ap.b1_currency)} → ${fmtMoney(ap.target_unit_price, ap.s4_currency)}`]);
    pairs.push(["Direction", fmtEnum(ap.align_side)]);
  } else if (action === "create_counterparty_order") {
    pairs.push(["Source → Target", `${fmtEnum(ap.source_system)} ${ap.source_doc_num} → ${fmtEnum(ap.target_system)} ${ap.counterparty_doc_num}`]);
    pairs.push(["Lines", `${(ap.lines || []).length} counterparty line(s)`]);
  } else if (action === "rescue_b1_stockout") {
    pairs.push(["B1 Plant / Order", `${ap.b1_plant || ""} · ${ap.b1_doc_num || ""}`]);
    pairs.push(["Part / Rescued", `${ap.canonical_part_id || ""} · ${fmtQty(ap.rescued_qty, ap.unit)} / ${fmtQty(ap.shortfall_qty, ap.unit)}`]);
    pairs.push(["Donor Legs", (ap.legs || []).map((l) => `${l.from_plant}→${l.to_plant}:${l.transfer_qty}`).join(", ") || "—"]);
  }

  // Pull supplemental evidence highlights (3D fit proofs, MrpDiff, XML validation proof, SAP anomaly code)
  if (ev.fit_measurements && Array.isArray(ev.fit_measurements)) {
    const minGap = ev.fit_measurements.reduce((m, x) => Math.min(m, toNum(x.gap_mm, Infinity)), Infinity);
    if (Number.isFinite(minGap)) pairs.push(["3D Fit Proof", `Min gap ${fmtMm(minGap)} (${ev.fit_measurements.length} checks)`]);
  } else if (ev.gap_mm !== undefined) {
    pairs.push(["3D Clearance", fmtMm(ev.gap_mm)]);
  }
  if (ev.disqualified_clashing_substitutes && Array.isArray(ev.disqualified_clashing_substitutes) && ev.disqualified_clashing_substitutes.length) {
    pairs.push(["3D Clashes Blocked", `${ev.disqualified_clashing_substitutes.length} clashing substitute(s) disqualified`]);
  }
  if (ev.mrp_diff && typeof ev.mrp_diff === "object") {
    const md = ev.mrp_diff;
    const summaryBits = [
      md.resolved_exceptions != null ? `${md.resolved_exceptions} exc resolved` : null,
      md.spend_delta != null ? `spend Δ ${md.spend_delta}` : null,
      md.orders_added != null ? `+${md.orders_added} orders` : null,
    ].filter(Boolean);
    if (summaryBits.length) pairs.push(["MrpDiff Impact", summaryBits.join(" · ")]);
  }
  if (ev.validator || ev.schema_proof) {
    pairs.push(["XML / Schema Proof", String(ev.schema_proof || ev.validator)]);
  }
  if (ev.anomaly_code) {
    pairs.push(["SAP Anomaly", `${ev.anomaly_code}${ev.record_id ? ` (${ev.record_id})` : ""}`]);
  }

  if (!pairs.length) {
    for (const [k, v] of Object.entries(ev).slice(0, 4)) {
      if (v !== null && v !== undefined && typeof v !== "object") {
        pairs.push([fmtEnum(k), String(v)]);
      }
    }
  }

  return pairs.slice(0, 6);
}

export async function renderCopilots(stage, ctx, isStale) {
  let proposals = [];
  let summary = null;
  let loadError = null;
  let statusFilter = "ALL";
  let runningCopilot = "";
  let busyProposalId = "";
  let copilotReports = {
    shortage: null,
    invoiceMatch: null,
    sapRepair: null,
  };
  let actionBanner = "";
  let cardFeedback = new Map();
  let decisionNotes = new Map();

  async function loadQueue() {
    const raw = await ctx.api.copilotsQueue();
    if (isStale()) return;
    const norm = normalizeQueue(raw);
    proposals = norm.proposals;
    summary = norm.summary;
  }

  try {
    await loadQueue();
  } catch (err) {
    loadError = err;
  }
  if (isStale()) return;

  async function launchCopilot(kind) {
    if (runningCopilot) return;
    runningCopilot = kind;
    actionBanner = "";
    render();
    try {
      let res;
      if (kind === "shortage") {
        res = await ctx.api.copilotRunShortage({});
        copilotReports.shortage = res?.report || res;
      } else if (kind === "invoiceMatch") {
        res = await ctx.api.copilotRunInvoiceMatch({});
        copilotReports.invoiceMatch = res?.report || res;
      } else {
        res = await ctx.api.copilotRunSapRepair({});
        copilotReports.sapRepair = res?.report || res;
      }
      if (isStale()) return;
      runningCopilot = "";
      const rep = res?.report || res;
      const addedCount =
        Array.isArray(rep?.proposals) ? rep.proposals.length
          : rep?.proposal ? 1
            : rep?.actionable_proposals_enqueued ?? rep?.proposals_enqueued ?? 0;
      actionBanner = banner({
        tone: "pass",
        title: `Copilot Run Complete (${fmtEnum(kind)})`,
        message: `Live analysis finished and enqueued ${addedCount} proposal(s) into the Human Approval Queue as Pending Approval.`,
      });
      ctx.toast(`Copilot enqueued ${addedCount} proposal(s)`, "pass");
      await loadQueue();
      if (!isStale()) render();
    } catch (err) {
      if (isStale()) return;
      runningCopilot = "";
      actionBanner = errorBanner(err, { context: `Copilot Launch Failed (${kind})` });
      render();
    }
  }

  async function decideProposal(id, verb) {
    if (busyProposalId) return;
    busyProposalId = `${id}:${verb}`;
    actionBanner = "";
    const note = (decisionNotes.get(id) || "").trim();
    render();
    try {
      let res;
      if (verb === "approve") {
        res = await ctx.api.copilotApprove(id, { note: note || "Approved via BOMCAD ERP Workbench" });
      } else if (verb === "reject") {
        res = await ctx.api.copilotReject(id, {
          reason: note || "Rejected by human reviewer",
        });
      } else {
        res = await ctx.api.copilotExecute(id, {});
      }
      if (isStale()) return;
      busyProposalId = "";
      const tone = verb === "reject" ? "warn" : "pass";
      const title =
        verb === "execute"
          ? `EXECUTED — Proposal ${id} Committed by ${ctx.role}`
          : verb === "approve"
            ? `APPROVED — Proposal ${id} Signed Off by ${ctx.role}`
            : `REJECTED — Proposal ${id} Closed by ${ctx.role}`;
      const execSummary =
        res?.execution_result?.summary ||
        res?.proposal?.execution_result?.summary ||
        res?.message ||
        `Transitioned with role '${ctx.role}' and recorded immutable copilot.* audit event.`;
      const html = banner({ tone, title, message: String(execSummary) });
      cardFeedback.set(id, html);
      actionBanner = html;
      ctx.toast(`${verb.toUpperCase()} succeeded (${ctx.role})`, tone === "pass" ? "pass" : "neutral");
      await loadQueue();
      if (!isStale()) render();
    } catch (err) {
      if (isStale()) return;
      busyProposalId = "";
      const html = errorBanner(err, { context: `Proposal ${verb.toUpperCase()} Refused` });
      cardFeedback.set(id, html);
      actionBanner = html;
      ctx.toast(err.isUnauthorized ? `HTTP 403 RBAC Refusal (${ctx.role})` : err.message, "danger");
      render();
    }
  }

  function renderCopilotRunSummary(report, kind) {
    if (!report) return "";
    if (kind === "shortage") {
      const enq = Array.isArray(report.proposals) ? report.proposals.length : (report.proposals_enqueued ?? 0);
      const disq = (report.substitute_evaluations || []).filter((s) => s.fit_passed === false || s.disqualified).length;
      return `
        <div class="banner banner-pass" style="padding: 8px 10px; font-size: 11.5px;">
          <div>
            <strong>Last run:</strong> ${enq} proposal(s) enqueued
            ${disq ? ` · ${disq} clashing 3D substitute(s) blocked` : ""}
          </div>
        </div>
      `;
    }
    if (kind === "invoiceMatch") {
      const inv = report.invoice_id || report.proposal?.action_payload?.invoice_id || "Invoice";
      const ok = report.approved_for_posting_proposal;
      return `
        <div class="banner ${ok ? "banner-pass" : "banner-warn"}" style="padding: 8px 10px; font-size: 11.5px;">
          <div>
            <strong>Last run (${esc(inv)}):</strong> ${esc(report.format || "")} ·
            ${ok ? "3-Way Match PASS → PostApInvoice queued" : "Exception → BlockInvoiceException queued"}
          </div>
        </div>
      `;
    }
    const scanned = report.total_anomalies_scanned ?? 0;
    const enq = report.actionable_proposals_enqueued ?? (report.proposals || []).length;
    return `
      <div class="banner banner-pass" style="padding: 8px 10px; font-size: 11.5px;">
        <div>
          <strong>Last run:</strong> Scanned ${scanned} SAP anomaly(ies) · ${enq} repair proposal(s) enqueued
        </div>
      </div>
    `;
  }

  function render() {
    const counts = {
      ALL: proposals.length,
      PendingApproval: summary?.pending_approval ?? proposals.filter((p) => canonicalStatus(p.status) === "PendingApproval").length,
      Approved: summary?.approved ?? proposals.filter((p) => canonicalStatus(p.status) === "Approved").length,
      Executed: summary?.executed ?? proposals.filter((p) => canonicalStatus(p.status) === "Executed").length,
      Rejected: summary?.rejected ?? proposals.filter((p) => canonicalStatus(p.status) === "Rejected").length,
    };

    const visible =
      statusFilter === "ALL"
        ? proposals
        : proposals.filter((p) => canonicalStatus(p.status) === statusFilter);

    const isAgentRole = normalizeRoleId(ctx.role) === "agent";

    stage.innerHTML = `
      <div class="view-header">
        <div>
          <h1 class="view-title">Agentic ERP Copilots &amp; Human Approval Queue</h1>
          <p class="view-subtitle">
            Autonomous copilots propose verified ERP actions; human roles (<code>Buyer</code>, <code>Planner</code>, <code>Accountant</code>, <code>Engineer</code>, <code>Admin</code>) gate every approval &amp; execution
          </p>
        </div>
        <div class="view-actions">
          ${badge(`Header RBAC Role: ${ctx.role}`, isAgentRole ? "danger" : "pass")}
        </div>
      </div>

      ${loadError ? errorBanner(loadError, { context: "Could not load /api/copilots/queue" }) : ""}

      <!-- Active RBAC Guard Banner -->
      ${isAgentRole ? `
        <div class="banner banner-warn" role="status">
          <div>
            <div class="banner-title">Active Role is <code>Agent</code> — Human-in-the-Loop RBAC Gate Active</div>
            <div>
              Autonomous <code>Agent</code> actors can launch all 3 copilots and enqueue <code>PendingApproval</code> proposals, but clicking
              <strong>Approve</strong>, <strong>Reject</strong>, or <strong>Execute</strong> below will trigger a live <strong>HTTP 403 Forbidden</strong> refusal from <code>bomcad serve</code>.
              Switch the top header RBAC Role selector to <strong>Buyer</strong>, <strong>Planner</strong>, or <strong>Admin</strong> for green execution.
            </div>
          </div>
          ${badge("403 Gate Demo Ready", "danger")}
        </div>
      ` : `
        <div class="banner banner-pass" role="status">
          <div>
            <div class="banner-title">Authorized Human Role Active: <code>${esc(ctx.role)}</code></div>
            <div>
              You can approve, reject, and idempotently execute proposals matching your required roles (or switch header RBAC Role to <code>Agent</code> to test live HTTP 403 refusal).
            </div>
          </div>
          ${badge("Human Sign-Off Enabled", "pass")}
        </div>
      `}

      ${actionBanner}

      <!-- Three Live Copilot Launch Cards -->
      <div class="copilot-launch-grid">
        <div class="copilot-launch-card">
          <div class="stack" style="gap: 6px;">
            <div class="row-between">
              <strong style="font-size: 13.5px;">Shortage + 3D Substitute Fit Copilot</strong>
              ${badge("MRP + 3D Fit", "accent")}
            </div>
            <div class="muted" style="font-size: 12px;">
              Runs live What-If MRP shortage analysis and physical <code>bomcad-fit</code> 3D clearance checks on substitute parts, disqualifying clashes and queuing verified PO/STO/swap proposals.
            </div>
            ${renderCopilotRunSummary(copilotReports.shortage, "shortage")}
          </div>
          <button type="button" class="btn btn-primary" data-launch-copilot="shortage" ${runningCopilot ? "disabled" : ""}>
            ${runningCopilot === "shortage" ? "Running 3D Shortage Copilot…" : "Run Shortage + 3D Fit Copilot"}
          </button>
        </div>

        <div class="copilot-launch-card">
          <div class="stack" style="gap: 6px;">
            <div class="row-between">
              <strong style="font-size: 13.5px;">XML/EDI Invoice 3-Way Match Copilot</strong>
              ${badge("XML / X12 / IDoc", "info")}
            </div>
            <div class="muted" style="font-size: 12px;">
              Validates XRechnung UBL, SAT CFDI 4.0, EDI X12 <code>810</code>, or SAP IDoc <code>INVOIC02</code> schemas &amp; signatures, runs live PO↔GR↔Invoice 3-way match, and queues AP or exception proposals.
            </div>
            ${renderCopilotRunSummary(copilotReports.invoiceMatch, "invoiceMatch")}
          </div>
          <button type="button" class="btn btn-primary" data-launch-copilot="invoiceMatch" ${runningCopilot ? "disabled" : ""}>
            ${runningCopilot === "invoiceMatch" ? "Matching Invoices…" : "Run Invoice 3-Way Match Copilot"}
          </button>
        </div>

        <div class="copilot-launch-card">
          <div class="stack" style="gap: 6px;">
            <div class="row-between">
              <strong style="font-size: 13.5px;">SAP S/4+B1 Dirty-Data Repair Copilot</strong>
              ${badge("SAP Shadow Diff", "warn")}
            </div>
            <div class="muted" style="font-size: 12px;">
              Scans live S/4HANA + Business One shadow-migration anomalies (bad UoMs, BOM cycles, IC price breaks, blind B1 stockouts) and queues auditable remediation actions.
            </div>
            ${renderCopilotRunSummary(copilotReports.sapRepair, "sapRepair")}
          </div>
          <button type="button" class="btn btn-primary" data-launch-copilot="sapRepair" ${runningCopilot ? "disabled" : ""}>
            ${runningCopilot === "sapRepair" ? "Synthesizing SAP Repairs…" : "Run SAP S/4+B1 Repair Copilot"}
          </button>
        </div>
      </div>

      <!-- Queue KPIs -->
      <div class="kpi-grid">
        ${kpiCard({ label: "Pending Approval", value: String(counts.PendingApproval), meta: "Awaiting human RBAC sign-off", tone: counts.PendingApproval > 0 ? "warn" : "pass" })}
        ${kpiCard({ label: "Approved", value: String(counts.Approved), meta: "Ready for idempotent execution", tone: "info" })}
        ${kpiCard({ label: "Executed", value: String(counts.Executed), meta: "Committed to live EventStore", tone: "pass" })}
        ${kpiCard({ label: "Rejected", value: String(counts.Rejected), meta: "Declined with audit reason", tone: counts.Rejected > 0 ? "danger" : "neutral" })}
      </div>

      <!-- Live Human Approval Queue -->
      <div class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">Live Human Approval Queue (${visible.length} / ${proposals.length})</h2>
            <div class="card-subtitle">Event-sourced <code>copilot.*</code> proposals with full 3D clearance, MrpDiff, XML schema, and SAP anomaly evidence</div>
          </div>
          ${badge(`${counts.PendingApproval} Pending`, counts.PendingApproval > 0 ? "warn" : "pass")}
        </div>
        <div class="card-toolbar">
          <div class="chip-row" role="tablist" aria-label="Filter proposals by status">
            ${STATUS_FILTERS.map((f) => `
              <button type="button" class="chip ${statusFilter === f.id ? "active" : ""}" data-q-filter="${esc(f.id)}">
                <span>${esc(f.label)}</span>
                <span class="mono">(${counts[f.id] ?? 0})</span>
              </button>
            `).join("")}
          </div>
        </div>
        <div class="card-body stack" style="gap: 12px;">
          ${visible.length ? visible.map((prop) => {
            const st = canonicalStatus(prop.status);
            const cardTone =
              st === "Executed" ? "status-executed"
                : st === "Approved" ? "status-approved"
                  : st === "Rejected" ? "status-rejected"
                    : "status-pending";
            const reqRoles = Array.isArray(prop.required_human_roles) ? prop.required_human_roles : [];
            const canAct = roleCanApprove(ctx.role, reqRoles);
            const evPairs = renderEvidenceFields(prop);
            const isBusy = busyProposalId.startsWith(`${prop.id}:`);
            const fb = cardFeedback.get(prop.id) || "";

            return `
              <article class="proposal-card ${cardTone}" data-proposal-id="${esc(prop.id)}">
                <div class="row-between">
                  <div class="row" style="gap: 6px;">
                    ${badge(fmtEnum(st), statusTone(st))}
                    ${badge(fmtEnum(prop.copilot_kind), "accent")}
                    ${badge(fmtEnum(prop.severity), statusTone(prop.severity))}
                    <span class="mono muted" style="font-size: 11px;">${esc(prop.id)} · ${esc(prop.company)}${prop.plant ? `/${esc(prop.plant)}` : ""}</span>
                  </div>
                  <button type="button" class="btn btn-subtle btn-xs" data-inspect-prop="${esc(prop.id)}">
                    Inspect Evidence JSON
                  </button>
                </div>

                <div>
                  <h3 style="margin: 0; font-size: 14.5px; font-weight: 700;">${esc(prop.title)}</h3>
                  <p style="margin: 4px 0 0; color: var(--fg-2); font-size: 12.5px;">${esc(prop.summary)}</p>
                </div>

                ${evPairs.length ? `
                  <div class="evidence-box">
                    ${evPairs.map(([k, v]) => `
                      <div class="evidence-kv">
                        <span class="evidence-k">${esc(k)}</span>
                        <span class="evidence-v mono">${esc(v)}</span>
                      </div>
                    `).join("")}
                  </div>
                ` : ""}

                <div class="row-between" style="font-size: 11.5px;">
                  <div class="row" style="gap: 6px;">
                    <span class="muted">Required Human Roles:</span>
                    ${reqRoles.length
                      ? reqRoles.map((r) => badge(fmtEnum(r), normalizeRoleId(r) === normalizeRoleId(ctx.role) ? "pass" : "neutral")).join("")
                      : badge("Admin", "neutral")}
                    ${isAgentRole
                      ? badge("Current role 'Agent' → HTTP 403", "danger")
                      : canAct
                        ? badge(`Authorized as ${ctx.role}`, "pass")
                        : badge(`Role '${ctx.role}' outside required set`, "warn")}
                  </div>
                  <div class="mono muted">
                    Proposed by ${esc(prop.proposed_by_actor || "copilot")} · ${esc(fmtDate(prop.proposed_at))}
                  </div>
                </div>

                ${prop.decided_by || prop.executed_by ? `
                  <div class="mono muted" style="font-size: 11px;">
                    ${prop.decided_by ? `Decision by <strong>${esc(prop.decided_by)}</strong> (${esc(fmtDate(prop.decided_at))})${prop.decision_note ? ` — "${esc(prop.decision_note)}"` : ""}` : ""}
                    ${prop.executed_by ? ` · Executed by <strong class="text-pass">${esc(prop.executed_by)}</strong> (${esc(fmtDate(prop.executed_at))})` : ""}
                  </div>
                ` : ""}

                <div class="row-between" style="gap: 8px; padding-top: 6px; border-top: 1px solid var(--line);">
                  <input
                    type="text"
                    class="mono"
                    style="flex: 1; min-width: 180px;"
                    data-prop-note="${esc(prop.id)}"
                    value="${esc(decisionNotes.get(prop.id) || "")}"
                    placeholder="Optional approval / rejection audit note…"
                    ${st === "Executed" || st === "Rejected" ? "disabled" : ""}
                  >
                  <div class="row" style="gap: 6px;">
                    ${st === "PendingApproval" ? `
                      <button type="button" class="btn btn-primary btn-sm" data-prop-action="approve" data-prop-id="${esc(prop.id)}" ${isBusy ? "disabled" : ""}>
                        ${busyProposalId === `${prop.id}:approve` ? "Approving…" : "Approve"}
                      </button>
                      <button type="button" class="btn btn-danger btn-sm" data-prop-action="reject" data-prop-id="${esc(prop.id)}" ${isBusy ? "disabled" : ""}>
                        ${busyProposalId === `${prop.id}:reject` ? "Rejecting…" : "Reject"}
                      </button>
                    ` : ""}
                    ${st === "Approved" ? `
                      <button type="button" class="btn kiosk-btn-pass btn-sm" data-prop-action="execute" data-prop-id="${esc(prop.id)}" ${isBusy ? "disabled" : ""}>
                        ${busyProposalId === `${prop.id}:execute` ? "Executing…" : "Execute Approved Action"}
                      </button>
                    ` : ""}
                    ${st === "Executed" ? badge("EXECUTED (IDEMPOTENT LOCK)", "pass") : ""}
                    ${st === "Rejected" ? badge("REJECTED", "danger") : ""}
                  </div>
                </div>

                ${fb}
              </article>
            `;
          }).join("") : emptyState("No proposals in selected queue status", "Launch one of the three autonomous copilots above to synthesize live verified proposals.")}
        </div>
      </div>
    `;

    // Wire copilot launchers
    stage.querySelectorAll("[data-launch-copilot]").forEach((btn) => {
      btn.addEventListener("click", () => launchCopilot(btn.dataset.launchCopilot));
    });

    // Wire status filter chips
    stage.querySelectorAll("[data-q-filter]").forEach((btn) => {
      btn.addEventListener("click", () => {
        statusFilter = btn.dataset.qFilter;
        render();
      });
    });

    // Wire audit note inputs
    stage.querySelectorAll("[data-prop-note]").forEach((inp) => {
      inp.addEventListener("input", () => {
        decisionNotes.set(inp.dataset.propNote, inp.value);
      });
    });

    // Wire Approve / Reject / Execute buttons
    stage.querySelectorAll("[data-prop-action]").forEach((btn) => {
      btn.addEventListener("click", () => decideProposal(btn.dataset.propId, btn.dataset.propAction));
    });

    // Wire raw evidence JSON inspector drawer
    stage.querySelectorAll("[data-inspect-prop]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const prop = proposals.find((p) => p.id === btn.dataset.inspectProp);
        if (!prop) return;
        ctx.openCodeDrawer({
          title: `Proposal Evidence · ${prop.id}`,
          subtitle: `${fmtEnum(prop.copilot_kind)} · ${canonicalStatus(prop.status)} · ${prop.company}`,
          content: JSON.stringify(
            {
              id: prop.id,
              status: prop.status,
              required_human_roles: prop.required_human_roles,
              evidence: prop.evidence,
              action_payload: prop.action_payload,
              execution_result: prop.execution_result,
            },
            null,
            2,
          ),
          contentType: "application/json",
        });
      });
    });
  }

  render();
}
