// Shared Engineering Agent Revisions UI (`GET` / `POST /api/engineering/revisions`).
// Consumed identically by Web ERP (`engineering.js`), Native Mac (`app/Operations/mount.js`),
// and Paired Remote (`web/remote/src/paired-frame.js`).
// Imports strictly from `../lib/api.js`, `../lib/format.js`, and `../lib/ui.js`.

import { ApiError } from "../lib/api.js";
import {
  esc,
  fmtDate,
  fmtEnum,
  fmtMm3,
  fmtMoney,
  fmtNum,
  toNum,
} from "../lib/format.js";
import {
  badge,
  banner,
  emptyState,
  errorBanner,
  loadingState,
  statusTone,
} from "../lib/ui.js";

const DEFAULT_DISCLAIMER =
  "Decisions are recorded in .bomcad/ only. Approving a proposal does not modify project source files or execute local commands.";

const STATUS_ORDER = ["all", "pending", "proposed", "approved", "rejected", "withdrawn"];

const REVISION_STATUS_META = {
  pending: { label: "Pending", tone: "warn", summary: "Waiting for local agent proposal" },
  proposed: { label: "Proposed", tone: "accent", summary: "Proposal ready for human review" },
  approved: { label: "Approved", tone: "pass", summary: "Recorded in .bomcad/ only" },
  rejected: { label: "Rejected", tone: "danger", summary: "Rejected — can be corrected" },
  withdrawn: { label: "Withdrawn", tone: "neutral", summary: "Withdrawn by operator" },
};

const EVIDENCE_STATUS_LABELS = {
  pass: "Pass",
  fits: "Fits",
  tight: "Tight",
  loose: "Loose",
  fail: "Fail",
  cuts: "Interference",
  warn: "Warning",
  current: "Current",
  stale: "Stale",
  within_budget: "Within budget",
  over_budget: "Over budget",
  unmeasured: "Unmeasured",
  not_applicable: "N/A",
};

const EVIDENCE_STATUS_TONES = {
  pass: "pass",
  fits: "pass",
  current: "pass",
  within_budget: "pass",
  tight: "warn",
  loose: "warn",
  stale: "warn",
  warn: "warn",
  unmeasured: "warn",
  fail: "danger",
  cuts: "danger",
  over_budget: "danger",
  not_applicable: "neutral",
};

const MAX_PROMPT_LEN = 4000;
const MAX_CONSTRAINTS_LEN = 2000;
const MAX_NOTE_LEN = 2000;

export function revisionStatusMeta(status) {
  const key = String(status || "").trim().toLowerCase();
  if (REVISION_STATUS_META[key]) return REVISION_STATUS_META[key];
  return {
    label: fmtEnum(key || "unknown"),
    tone: statusTone(key),
    summary: "",
  };
}

export function evidenceStatusMeta(status) {
  const key = String(status || "").trim().toLowerCase();
  return {
    label: EVIDENCE_STATUS_LABELS[key] || fmtEnum(key || "unmeasured"),
    tone: EVIDENCE_STATUS_TONES[key] || statusTone(key),
  };
}

export function formatClearanceMm(val, digits = 2) {
  const n = toNum(val);
  if (!Number.isFinite(n)) return "—";
  return `${n.toFixed(digits)} mm`;
}

export function formatGrams(val, digits = 2) {
  const n = toNum(val);
  if (!Number.isFinite(n)) return "—";
  return `${fmtNum(n, digits)} g`;
}

export function formatDurationMinutes(minutes) {
  const n = toNum(minutes);
  if (!Number.isFinite(n) || n < 0) return "—";
  const totalSec = Math.round(n * 60);
  if (totalSec === 0) return "0m";
  const hrs = Math.floor(totalSec / 3600);
  const mins = Math.floor((totalSec % 3600) / 60);
  const secs = totalSec % 60;
  if (hrs > 0) {
    return secs > 0 ? `${hrs}h ${mins}m ${secs}s` : `${hrs}h ${mins}m`;
  }
  if (mins > 0) {
    return secs > 0 ? `${mins}m ${secs}s` : `${mins}m`;
  }
  return `${secs}s`;
}

export function summarizeCounts(requests, providedCounts = null) {
  if (providedCounts && typeof providedCounts === "object" && typeof providedCounts.total === "number") {
    return {
      total: providedCounts.total,
      pending: providedCounts.pending || 0,
      proposed: providedCounts.proposed || 0,
      approved: providedCounts.approved || 0,
      rejected: providedCounts.rejected || 0,
      withdrawn: providedCounts.withdrawn || 0,
    };
  }
  const list = Array.isArray(requests) ? requests : [];
  const counts = { total: list.length, pending: 0, proposed: 0, approved: 0, rejected: 0, withdrawn: 0 };
  for (const req of list) {
    const s = String(req?.status || "").toLowerCase();
    if (s in counts) counts[s] += 1;
  }
  return counts;
}

function normalizeTarget(target) {
  if (!target) return null;
  if (typeof target === "string") {
    const id = target.trim();
    return id ? { id, name: "", kind: "" } : null;
  }
  if (typeof target === "object") {
    const id = String(target.id ?? target.part_id ?? target.part ?? "").trim();
    if (!id) return null;
    return {
      id,
      name: String(target.name ?? target.part_name ?? "").trim(),
      kind: String(target.kind ?? "").trim(),
    };
  }
  return null;
}

function activeRoleOf(ctx) {
  if (ctx?.role) return String(ctx.role).trim();
  if (typeof ctx?.api?.getRole === "function") return String(ctx.api.getRole() || "").trim();
  return "";
}

function isRbacError(err) {
  return Boolean(
    err?.isUnauthorized ||
      err?.status === 401 ||
      err?.status === 403 ||
      (err instanceof ApiError && (err.status === 401 || err.status === 403 || err.isUnauthorized)),
  );
}

function isConflictError(err) {
  return Number(err?.status) === 409;
}

function isIntegrityError(err) {
  return Number(err?.status) === 422;
}

function activeProposalOf(req) {
  if (!req || typeof req !== "object") return null;
  if (req.latest_proposal && typeof req.latest_proposal === "object") return req.latest_proposal;
  const list = Array.isArray(req.proposals) ? req.proposals : [];
  if (req.proposal_id) {
    const match = list.find((p) => p?.id === req.proposal_id);
    if (match) return match;
  }
  return list[0] || null;
}

function fetchRevisions(ctx, partId, signal) {
  const opts = signal ? { signal } : {};
  if (typeof ctx?.api?.engineeringRevisions === "function") {
    return ctx.api.engineeringRevisions(partId || "", opts);
  }
  return ctx.api.get("/api/engineering/revisions", partId ? { part: partId } : null, opts);
}

function postRevision(ctx, body) {
  if (typeof ctx?.api?.postEngineeringRevision === "function") {
    return ctx.api.postEngineeringRevision(body);
  }
  return ctx.api.post("/api/engineering/revisions", body);
}

function renderRbacBanner(err, role, { showRetry = false } = {}) {
  const status = Number(err?.status) || 403;
  const roleDetail = role ? ` Active role: ${role}.` : "";
  const serverMsg = err?.message || "Engineering revisions require an explicit engineer or admin role in X-Bomcad-Role.";
  const actionHtml = showRetry
    ? `<button type="button" class="btn btn-subtle btn-sm" data-reload-queue>Retry</button>`
    : "";
  return `
    <div class="rev-feedback-slot" data-rbac-banner="true">
      ${banner({
        tone: "danger",
        title: `Access denied (HTTP ${status}) — Engineer or Admin role required`,
        message: `${serverMsg}${roleDetail} Local agents supply proposals through the bomcad-revisions CLI rather than operator HTTP.`,
        actionHtml,
      })}
    </div>
  `;
}

function renderConflictBanner(err, requestId = "") {
  const msg =
    err?.message ||
    "This revision request changed concurrently. Reload the queue to inspect the latest version and proposal before retrying.";
  const actionHtml = `<button type="button" class="btn btn-primary btn-sm" data-reload-queue${requestId ? ` data-focus-request="${esc(requestId)}"` : ""}>Reload latest queue</button>`;
  return `
    <div class="rev-feedback-slot" data-conflict-banner="true">
      ${banner({
        tone: "warn",
        title: "Version conflict (HTTP 409) — Queue updated concurrently",
        message: msg,
        actionHtml,
      })}
    </div>
  `;
}

function renderIntegrityBanner(err) {
  const actionHtml = `<button type="button" class="btn btn-subtle btn-sm" data-reload-queue>Reload queue</button>`;
  return `
    <div class="rev-feedback-slot" data-integrity-banner="true">
      ${banner({
        tone: "danger",
        title: "Integrity verification failed (HTTP 422)",
        message: err?.message || "Stored proposal SHA-256 verification or .bomcad/ storage confinement failed closed.",
        actionHtml,
      })}
    </div>
  `;
}

function renderActionError(err, role, { context = "Revision action failed", requestId = "", showRetry = false } = {}) {
  if (isRbacError(err)) return renderRbacBanner(err, role, { showRetry });
  if (isConflictError(err)) return renderConflictBanner(err, requestId);
  if (isIntegrityError(err)) return renderIntegrityBanner(err);
  const actionHtml = showRetry
    ? `<button type="button" class="btn btn-subtle btn-sm" data-reload-queue>Reload</button>`
    : "";
  return `
    <div class="rev-feedback-slot">
      ${actionHtml
        ? banner({ tone: "danger", title: context, message: err?.message || String(err), actionHtml })
        : errorBanner(err, { context })}
    </div>
  `;
}

function renderFitEvidenceCard(fit) {
  if (!fit || typeof fit !== "object") {
    return `
      <section class="rev-ev-card rev-ev-empty" data-evidence-kind="fit">
        <div class="rev-ev-head">
          <h4>Fit</h4>
          ${badge("Not supplied", "neutral")}
        </div>
        <p class="rev-ev-summary muted">No fit measurement was attached to this proposal.</p>
      </section>
    `;
  }
  const meta = evidenceStatusMeta(fit.status);
  const pairs = Array.isArray(fit.pairs) ? fit.pairs : [];
  const interferenceVal = toNum(fit.interference_mm3);
  const interferenceTone = Number.isFinite(interferenceVal)
    ? interferenceVal > 0
      ? "text-danger"
      : "text-pass"
    : "";

  return `
    <section class="rev-ev-card tone-${esc(meta.tone)}" data-evidence-kind="fit">
      <div class="rev-ev-head">
        <h4>Fit</h4>
        ${badge(meta.label, meta.tone)}
      </div>
      <dl class="rev-ev-metrics">
        <div>
          <dt>Min clearance</dt>
          <dd class="mono">${esc(formatClearanceMm(fit.min_clearance_mm))}</dd>
        </div>
        <div>
          <dt>Interference</dt>
          <dd class="mono ${interferenceTone}">${esc(fmtMm3(fit.interference_mm3))}</dd>
        </div>
        ${fit.target_range_mm ? `
          <div class="rev-ev-span">
            <dt>Target range</dt>
            <dd class="mono">${esc(fit.target_range_mm)}</dd>
          </div>
        ` : ""}
      </dl>
      ${fit.summary ? `<p class="rev-ev-summary">${esc(fit.summary)}</p>` : ""}
      ${pairs.length ? `
        <div class="rev-fit-pairs" aria-label="Fit pair measurements">
          ${pairs
            .map((pair) => {
              const pairMeta = pair?.state ? evidenceStatusMeta(pair.state) : null;
              return `
                <div class="rev-fit-pair">
                  <span class="rev-fit-pair-names mono">${esc(pair?.a || "—")} ↔ ${esc(pair?.b || "—")}</span>
                  <span class="rev-fit-pair-reading">
                    <span class="mono">${esc(formatClearanceMm(pair?.gap_mm))}</span>
                    ${pairMeta ? badge(pairMeta.label, pairMeta.tone) : ""}
                  </span>
                </div>
              `;
            })
            .join("")}
        </div>
      ` : ""}
    </section>
  `;
}

function renderSliceEvidenceCard(slice) {
  if (!slice || typeof slice !== "object") {
    return `
      <section class="rev-ev-card rev-ev-empty" data-evidence-kind="slice">
        <div class="rev-ev-head">
          <h4>Slice</h4>
          ${badge("Not supplied", "neutral")}
        </div>
        <p class="rev-ev-summary muted">No print slice evidence was attached to this proposal.</p>
      </section>
    `;
  }
  const meta = evidenceStatusMeta(slice.status);
  const durationMinutes =
    slice.print_time_minutes != null
      ? slice.print_time_minutes
      : slice.print_time_seconds != null
        ? toNum(slice.print_time_seconds) / 60
        : slice.duration_seconds != null
          ? toNum(slice.duration_seconds) / 60
          : null;
  const slicerVersion = slice.slicer_version || slice.slicer || "";
  const freshLabel =
    slice.slice_fresh === true
      ? "Fresh"
      : slice.slice_fresh === false
        ? "Stale"
        : "—";
  const freshTone = slice.slice_fresh === true ? "text-pass" : slice.slice_fresh === false ? "text-warn" : "";

  return `
    <section class="rev-ev-card tone-${esc(meta.tone)}" data-evidence-kind="slice">
      <div class="rev-ev-head">
        <h4>Slice</h4>
        ${badge(meta.label, meta.tone)}
      </div>
      <dl class="rev-ev-metrics">
        <div>
          <dt>Layers</dt>
          <dd class="mono">${esc(slice.layers != null ? fmtNum(slice.layers, 0) : "—")}</dd>
        </div>
        <div>
          <dt>Duration</dt>
          <dd class="mono">${esc(formatDurationMinutes(durationMinutes))}</dd>
        </div>
        <div>
          <dt>Filament</dt>
          <dd class="mono">${esc(formatGrams(slice.filament_grams))}</dd>
        </div>
        <div>
          <dt>Freshness</dt>
          <dd class="${freshTone}">${esc(freshLabel)}</dd>
        </div>
        ${slice.printer ? `
          <div class="rev-ev-span">
            <dt>Printer</dt>
            <dd>${esc(slice.printer)}</dd>
          </div>
        ` : ""}
        ${slice.material ? `
          <div class="rev-ev-span">
            <dt>Material</dt>
            <dd>${esc(slice.material)}</dd>
          </div>
        ` : ""}
        ${slicerVersion ? `
          <div class="rev-ev-span">
            <dt>Slicer version</dt>
            <dd class="mono">${esc(slicerVersion)}</dd>
          </div>
        ` : ""}
      </dl>
      ${slice.summary ? `<p class="rev-ev-summary">${esc(slice.summary)}</p>` : ""}
    </section>
  `;
}

function renderCostEvidenceCard(cost) {
  if (!cost || typeof cost !== "object") {
    return `
      <section class="rev-ev-card rev-ev-empty" data-evidence-kind="cost">
        <div class="rev-ev-head">
          <h4>Cost</h4>
          ${badge("Not supplied", "neutral")}
        </div>
        <p class="rev-ev-summary muted">No unit-cost comparison was attached to this proposal.</p>
      </section>
    `;
  }
  const meta = evidenceStatusMeta(cost.status);
  const ccy = cost.currency || "";
  const deltaNum = toNum(cost.delta_unit_cost);
  const deltaTone = Number.isFinite(deltaNum)
    ? deltaNum > 0
      ? "text-warn"
      : deltaNum < 0
        ? "text-pass"
        : ""
    : "";

  return `
    <section class="rev-ev-card tone-${esc(meta.tone)}" data-evidence-kind="cost">
      <div class="rev-ev-head">
        <h4>Cost</h4>
        ${badge(meta.label, meta.tone)}
      </div>
      <dl class="rev-ev-metrics">
        <div>
          <dt>Current unit</dt>
          <dd class="mono">${esc(fmtMoney(cost.current_unit_cost, ccy))}</dd>
        </div>
        <div>
          <dt>Proposed unit</dt>
          <dd class="mono">${esc(fmtMoney(cost.proposed_unit_cost, ccy))}</dd>
        </div>
        <div>
          <dt>Unit delta</dt>
          <dd class="mono ${deltaTone}">${esc(fmtMoney(cost.delta_unit_cost, ccy, { signed: true }))}</dd>
        </div>
        ${cost.lead_time_days != null ? `
          <div>
            <dt>Lead time</dt>
            <dd class="mono">${esc(`${fmtNum(cost.lead_time_days, 0)} d`)}</dd>
          </div>
        ` : ""}
        ${cost.tooling_cost != null ? `
          <div class="rev-ev-span">
            <dt>Tooling cost</dt>
            <dd class="mono">${esc(fmtMoney(cost.tooling_cost, ccy))}</dd>
          </div>
        ` : ""}
      </dl>
      ${cost.summary ? `<p class="rev-ev-summary">${esc(cost.summary)}</p>` : ""}
      ${cost.notes ? `<p class="rev-ev-note">${esc(cost.notes)}</p>` : ""}
    </section>
  `;
}

function renderProposalSection(proposal, allProposals = []) {
  if (!proposal) return "";
  const affectedFiles = Array.isArray(proposal.affected_files) ? proposal.affected_files : [];
  const digest = String(proposal.content_digest || "");
  const olderProposals = allProposals.filter((p) => p && p.id !== proposal.id);

  return `
    <div class="rev-proposal" data-proposal-id="${esc(proposal.id)}">
      <div class="rev-proposal-head">
        <div class="rev-proposal-title-row">
          ${badge(`Proposal #${proposal.proposal_number ?? 1}`, "info")}
          <strong class="rev-proposal-summary-title">${esc(proposal.summary || "Agent proposal")}</strong>
        </div>
        <div class="rev-proposal-byline">
          <span>Agent: <strong>${esc(proposal.agent_name || "local-agent")}</strong></span>
          <span class="mono">${esc(proposal.id)}</span>
          <span>${esc(fmtDate(proposal.created_at))}</span>
        </div>
      </div>

      ${proposal.rationale ? `<p class="rev-proposal-rationale">${esc(proposal.rationale)}</p>` : ""}

      <div class="rev-evidence-grid">
        ${renderFitEvidenceCard(proposal.fit)}
        ${renderSliceEvidenceCard(proposal.slice)}
        ${renderCostEvidenceCard(proposal.cost)}
      </div>

      <div class="rev-proposal-meta">
        <div class="rev-files-block">
          <div class="rev-meta-label">Affected files <span class="muted">(informational — not modified automatically)</span></div>
          ${affectedFiles.length
            ? `<ul class="rev-file-list">${affectedFiles.map((f) => `<li class="rev-file-chip mono">${esc(f)}</li>`).join("")}</ul>`
            : `<span class="muted rev-meta-empty">No affected files listed.</span>`}
        </div>
        <div class="rev-digest-block">
          <div class="rev-digest-head">
            <span class="rev-meta-label">SHA-256 proposal digest</span>
            ${digest ? `<button type="button" class="btn btn-subtle btn-xs" data-copy-digest="${esc(digest)}">Copy SHA-256</button>` : ""}
          </div>
          <code class="rev-digest-value mono" data-proposal-digest="${esc(digest)}">${esc(digest || "—")}</code>
        </div>
      </div>

      ${olderProposals.length ? `
        <details class="rev-disclosure">
          <summary>Earlier proposals (${olderProposals.length})</summary>
          <div class="rev-disclosure-body">
            ${olderProposals
              .map(
                (old) => `
                  <div class="rev-old-proposal">
                    <div class="row-between">
                      <span><strong>Proposal #${esc(old.proposal_number)}</strong> · ${esc(old.agent_name)}</span>
                      <span class="mono muted">${esc(fmtDate(old.created_at))}</span>
                    </div>
                    <div>${esc(old.summary)}</div>
                    <code class="rev-digest-mini mono">${esc(old.content_digest || "")}</code>
                  </div>
                `,
              )
              .join("")}
          </div>
        </details>
      ` : ""}
    </div>
  `;
}

function renderHistoryDisclosure(history) {
  const events = Array.isArray(history) ? history : [];
  if (!events.length) return "";
  return `
    <details class="rev-disclosure">
      <summary>Audit history (${events.length})</summary>
      <ol class="rev-history-list">
        ${events
          .map(
            (ev) => `
              <li class="rev-history-item">
                <div class="rev-history-head">
                  ${badge(fmtEnum(ev.event_type), revisionStatusMeta(ev.to_status).tone)}
                  <span class="mono">v${esc(ev.request_version)}</span>
                  <span>${esc(ev.actor)} <span class="muted">(${esc(ev.actor_role)})</span></span>
                  <span class="mono muted rev-history-time">${esc(fmtDate(ev.created_at))}</span>
                </div>
                ${ev.note ? `<div class="rev-history-note">${esc(ev.note)}</div>` : ""}
                ${ev.proposal_digest ? `<code class="rev-digest-mini mono">sha256: ${esc(ev.proposal_digest.slice(0, 16))}…</code>` : ""}
              </li>
            `,
          )
          .join("")}
      </ol>
    </details>
  `;
}

function renderActionPanel(req, activePanel, draft, disclaimer, busy) {
  if (!activePanel || activePanel.requestId !== req.id) return "";
  const proposal = activeProposalOf(req);
  const mode = activePanel.mode;
  const validationHtml = draft?.error
    ? `<div class="rev-inline-error" role="alert">${esc(draft.error)}</div>`
    : "";

  if (mode === "approve") {
    const confirmed = Boolean(draft?.confirmed);
    const note = draft?.note || "";
    const shortDigest = proposal?.content_digest ? `${proposal.content_digest.slice(0, 16)}…${proposal.content_digest.slice(-8)}` : "—";
    return `
      <form class="rev-action-panel rev-panel-approve" data-panel-form="approve" data-request-id="${esc(req.id)}">
        <div class="rev-panel-title">Confirm human approval</div>
        <p class="rev-panel-copy">
          Approving pins version <code class="mono">v${esc(req.version)}</code>, proposal
          <code class="mono">${esc(proposal?.id || "—")}</code>, and SHA-256 digest
          <code class="mono" title="${esc(proposal?.content_digest || "")}">${esc(shortDigest)}</code>.
        </p>
        <p class="rev-panel-disclaimer">${esc(disclaimer)}</p>
        <label class="rev-field">
          <span>Approval note <span class="muted">(optional)</span></span>
          <input type="text" maxlength="${MAX_NOTE_LEN}" data-panel-field="note" data-request-id="${esc(req.id)}"
            placeholder="e.g. Verified 0.20 mm fit clearance and PETG slice" value="${esc(note)}" ${busy ? "disabled" : ""}>
        </label>
        <label class="rev-checkbox-row">
          <input type="checkbox" data-approve-confirm="true" data-request-id="${esc(req.id)}" ${confirmed ? "checked" : ""} ${busy ? "disabled" : ""}>
          <span>I have reviewed the Fit, Slice, Cost evidence and SHA-256 digest and confirm recording approval in <code>.bomcad/</code> only (source files stay untouched).</span>
        </label>
        ${validationHtml}
        <div class="rev-panel-actions">
          <button type="submit" class="btn btn-primary" data-confirm-approve="${esc(req.id)}" ${!confirmed || busy ? "disabled" : ""}>
            ${busy ? "Recording approval…" : "Confirm approval"}
          </button>
          <button type="button" class="btn btn-subtle" data-cancel-panel="${esc(req.id)}" ${busy ? "disabled" : ""}>Cancel</button>
        </div>
      </form>
    `;
  }

  if (mode === "reject") {
    const reason = draft?.reason || "";
    return `
      <form class="rev-action-panel rev-panel-reject" data-panel-form="reject" data-request-id="${esc(req.id)}">
        <div class="rev-panel-title">Reject proposal</div>
        <p class="rev-panel-copy">A rejection reason is required and recorded in the <code>.bomcad/</code> audit log.</p>
        <label class="rev-field">
          <span>Rejection reason <span class="text-danger">*</span></span>
          <textarea rows="2" maxlength="${MAX_NOTE_LEN}" data-panel-field="reason" data-request-id="${esc(req.id)}"
            placeholder="Explain what failed or what the local agent must change" required ${busy ? "disabled" : ""}>${esc(reason)}</textarea>
        </label>
        ${validationHtml}
        <div class="rev-panel-actions">
          <button type="submit" class="btn btn-danger" data-submit-reject="${esc(req.id)}" ${busy ? "disabled" : ""}>
            ${busy ? "Recording rejection…" : "Record rejection"}
          </button>
          <button type="button" class="btn btn-subtle" data-cancel-panel="${esc(req.id)}" ${busy ? "disabled" : ""}>Cancel</button>
        </div>
      </form>
    `;
  }

  if (mode === "correct") {
    const promptVal = draft?.prompt ?? req.prompt ?? "";
    const constraintsVal = draft?.constraints ?? req.constraints ?? "";
    const noteVal = draft?.note || "";
    return `
      <form class="rev-action-panel rev-panel-correct" data-panel-form="correct" data-request-id="${esc(req.id)}">
        <div class="rev-panel-title">Correct revision request</div>
        <p class="rev-panel-copy">Saving a correction increments version <code class="mono">v${esc(req.version)}</code> and returns the request to <strong>Pending</strong> for a fresh local-agent proposal.</p>
        <label class="rev-field">
          <span>Updated prompt <span class="text-danger">*</span></span>
          <textarea rows="3" maxlength="${MAX_PROMPT_LEN}" data-panel-field="prompt" data-request-id="${esc(req.id)}"
            required ${busy ? "disabled" : ""}>${esc(promptVal)}</textarea>
        </label>
        <label class="rev-field">
          <span>Updated constraints <span class="muted">(optional)</span></span>
          <input type="text" maxlength="${MAX_CONSTRAINTS_LEN}" data-panel-field="constraints" data-request-id="${esc(req.id)}"
            value="${esc(constraintsVal)}" ${busy ? "disabled" : ""}>
        </label>
        <label class="rev-field">
          <span>Correction note <span class="muted">(optional)</span></span>
          <input type="text" maxlength="${MAX_NOTE_LEN}" data-panel-field="note" data-request-id="${esc(req.id)}"
            placeholder="Why the request was updated" value="${esc(noteVal)}" ${busy ? "disabled" : ""}>
        </label>
        ${validationHtml}
        <div class="rev-panel-actions">
          <button type="submit" class="btn btn-primary" data-submit-correct="${esc(req.id)}" ${busy ? "disabled" : ""}>
            ${busy ? "Saving correction…" : "Save correction"}
          </button>
          <button type="button" class="btn btn-subtle" data-cancel-panel="${esc(req.id)}" ${busy ? "disabled" : ""}>Cancel</button>
        </div>
      </form>
    `;
  }

  if (mode === "withdraw") {
    const reason = draft?.reason || "";
    return `
      <form class="rev-action-panel rev-panel-withdraw" data-panel-form="withdraw" data-request-id="${esc(req.id)}">
        <div class="rev-panel-title">Withdraw revision request</div>
        <p class="rev-panel-copy">Withdrawing closes request <code class="mono">${esc(req.id)}</code> without applying any changes.</p>
        <label class="rev-field">
          <span>Reason <span class="muted">(optional)</span></span>
          <input type="text" maxlength="${MAX_NOTE_LEN}" data-panel-field="reason" data-request-id="${esc(req.id)}"
            placeholder="e.g. Superseded by another engineering change" value="${esc(reason)}" ${busy ? "disabled" : ""}>
        </label>
        ${validationHtml}
        <div class="rev-panel-actions">
          <button type="submit" class="btn btn-danger" data-submit-withdraw="${esc(req.id)}" ${busy ? "disabled" : ""}>
            ${busy ? "Withdrawing…" : "Confirm withdrawal"}
          </button>
          <button type="button" class="btn btn-subtle" data-cancel-panel="${esc(req.id)}" ${busy ? "disabled" : ""}>Cancel</button>
        </div>
      </form>
    `;
  }

  return "";
}

function renderDecisionRecord(req) {
  if (!["approved", "rejected", "withdrawn"].includes(req.status)) return "";
  const tone = req.status === "approved" ? "pass" : req.status === "rejected" ? "danger" : "neutral";
  const label = req.status === "approved" ? "Approved" : req.status === "rejected" ? "Rejected" : "Withdrawn";
  const by = [req.decision_by, req.decision_role ? `(${req.decision_role})` : ""].filter(Boolean).join(" ");
  const at = req.decision_at ? fmtDate(req.decision_at) : "";
  return `
    <div class="rev-decision rev-decision-${tone}">
      <div class="rev-decision-head">
        ${badge(label, tone)}
        ${by ? `<span>by <strong>${esc(by)}</strong></span>` : ""}
        ${at ? `<span class="mono muted">${esc(at)}</span>` : ""}
      </div>
      ${req.decision_note ? `<div class="rev-decision-note">${esc(req.decision_note)}</div>` : ""}
      ${req.status === "approved"
        ? `<div class="rev-decision-local">Recorded in <code>.bomcad/</code> only (<code>applies_changes: false</code>) — source files were not modified.</div>`
        : ""}
    </div>
  `;
}

function renderRequestCard(req, { activePanel, panelDraft, cardFeedback, disclaimer, busy }) {
  const statusMeta = revisionStatusMeta(req.status);
  const proposal = activeProposalOf(req);
  const canApprove = req.status === "proposed" && Boolean(proposal?.id && proposal?.content_digest);
  const canReject = req.status === "proposed";
  const canCorrect = ["pending", "proposed", "rejected"].includes(req.status);
  const canWithdraw = ["pending", "proposed"].includes(req.status);
  const hasActions = canApprove || canReject || canCorrect || canWithdraw;
  const isOpen = activePanel?.requestId === req.id;

  return `
    <article class="rev-card rev-status-${esc(req.status)}" data-request-card="${esc(req.id)}" data-request-version="${esc(req.version)}">
      <div class="rev-card-head">
        <div class="rev-card-ident">
          ${badge(statusMeta.label, statusMeta.tone)}
          <span class="rev-req-id mono">${esc(req.id)}</span>
          <span class="rev-part-tag">${esc(req.part_name || req.part_id)} <span class="mono">${esc(req.part_id)}</span></span>
        </div>
        <div class="rev-card-meta">
          <span class="badge badge-neutral mono">v${esc(req.version)}</span>
          <span class="mono muted">${esc(fmtDate(req.updated_at || req.created_at))}</span>
        </div>
      </div>

      <div class="rev-request-body">
        <p class="rev-prompt">${esc(req.prompt)}</p>
        ${req.constraints ? `
          <div class="rev-constraints">
            <span class="rev-meta-label">Constraints</span>
            <span>${esc(req.constraints)}</span>
          </div>
        ` : ""}
        <div class="rev-requester">
          Requested by <strong>${esc(req.requested_by || "operator")}</strong>
          <span class="muted">(${esc(req.requested_role || "engineer")})</span>
          · <span class="mono muted">${esc(fmtDate(req.created_at))}</span>
        </div>
      </div>

      ${renderDecisionRecord(req)}

      ${proposal ? renderProposalSection(proposal, req.proposals) : `
        ${req.status === "pending" ? `
          <div class="rev-awaiting-box">
            <strong>Awaiting local agent proposal</strong>
            <span>Run <code class="mono">bomcad-revisions pending --project &lt;project-dir&gt; --part ${esc(req.part_id)}</code> locally to inspect this request and submit a structured proposal via <code class="mono">bomcad-revisions propose</code>.</span>
          </div>
        ` : ""}
      `}

      ${cardFeedback || ""}

      ${hasActions ? `
        <div class="rev-card-actions" role="group" aria-label="Revision request actions">
          ${canApprove ? `<button type="button" class="btn btn-primary btn-sm" data-rev-action="approve" data-request-id="${esc(req.id)}" aria-expanded="${isOpen && activePanel.mode === "approve"}" ${busy ? "disabled" : ""}>Approve…</button>` : ""}
          ${canReject ? `<button type="button" class="btn btn-danger btn-sm" data-rev-action="reject" data-request-id="${esc(req.id)}" aria-expanded="${isOpen && activePanel.mode === "reject"}" ${busy ? "disabled" : ""}>Reject…</button>` : ""}
          ${canCorrect ? `<button type="button" class="btn btn-subtle btn-sm" data-rev-action="correct" data-request-id="${esc(req.id)}" aria-expanded="${isOpen && activePanel.mode === "correct"}" ${busy ? "disabled" : ""}>Correct…</button>` : ""}
          ${canWithdraw ? `<button type="button" class="btn btn-subtle btn-sm" data-rev-action="withdraw" data-request-id="${esc(req.id)}" aria-expanded="${isOpen && activePanel.mode === "withdraw"}" ${busy ? "disabled" : ""}>Withdraw…</button>` : ""}
        </div>
      ` : ""}

      ${renderActionPanel(req, activePanel, panelDraft, disclaimer, busy)}
      ${renderHistoryDisclosure(req.history)}
    </article>
  `;
}

export async function renderRevisions(stage, ctx, isStale = () => false, target = null) {
  let disposed = false;
  let loadController = null;
  const stale = () => disposed || Boolean(isStale?.());

  const cleanup = () => {
    disposed = true;
    loadController?.abort();
  };

  if (stale()) return cleanup;

  const scopedTarget = normalizeTarget(target);
  const state = {
    project: "",
    part: scopedTarget ? { id: scopedTarget.id, name: scopedTarget.name, kind: scopedTarget.kind } : null,
    appliesChanges: false,
    disclaimer: DEFAULT_DISCLAIMER,
    counts: summarizeCounts([]),
    requests: [],
    statusFilter: "all",
    loadError: null,
    topFeedback: "",
    cardFeedback: new Map(),
    draftPart: scopedTarget?.id || "",
    draftPrompt: "",
    draftConstraints: "",
    formError: "",
    activePanel: null, // { requestId, mode }
    panelDrafts: new Map(),
    busy: false,
    loading: true,
  };

  function applyPayload(data) {
    if (!data || typeof data !== "object") return;
    if (data.project) state.project = String(data.project);
    if (data.part && typeof data.part === "object") {
      state.part = {
        id: String(data.part.id || scopedTarget?.id || ""),
        name: String(data.part.name || scopedTarget?.name || data.part.id || ""),
        kind: String(data.part.kind || scopedTarget?.kind || ""),
      };
    }
    state.appliesChanges = Boolean(data.applies_changes);
    if (data.disclaimer) state.disclaimer = String(data.disclaimer);
    const list = Array.isArray(data.requests) ? data.requests : [];
    state.requests = list;
    state.counts = summarizeCounts(list, data.counts);
  }

  async function loadQueue({ clearFeedback = false } = {}) {
    loadController?.abort();
    loadController = new AbortController();
    const { signal } = loadController;
    state.loading = true;
    state.loadError = null;
    if (clearFeedback) {
      state.topFeedback = "";
      state.cardFeedback.clear();
      state.activePanel = null;
      state.panelDrafts.clear();
    }
    if (!state.requests.length && !state.project) {
      stage.innerHTML = loadingState("Loading revision requests…");
    } else {
      render();
    }
    try {
      const data = await fetchRevisions(ctx, scopedTarget?.id || "", signal);
      if (signal.aborted || stale()) return;
      state.loading = false;
      state.loadError = null;
      applyPayload(data);
      // Drop any open panel whose request disappeared or moved out of an editable state
      if (state.activePanel) {
        const current = state.requests.find((r) => r.id === state.activePanel.requestId);
        if (!current) {
          state.activePanel = null;
        }
      }
      render();
    } catch (err) {
      if (signal.aborted || stale()) return;
      state.loading = false;
      state.loadError = err;
      render();
    }
  }

  async function runMutation(body, { requestId = "", successTitle = "", successMessage = "", clearForm = false } = {}) {
    if (state.busy || stale()) return;
    state.busy = true;
    state.formError = "";
    state.topFeedback = "";
    if (requestId) state.cardFeedback.delete(requestId);
    render();
    try {
      const data = await postRevision(ctx, body);
      if (stale()) return;
      state.busy = false;
      state.activePanel = null;
      if (requestId) state.panelDrafts.delete(requestId);
      if (clearForm) {
        state.draftPrompt = "";
        state.draftConstraints = "";
      }
      if (scopedTarget?.id) {
        applyPayload(data);
      } else {
        if (data?.disclaimer) state.disclaimer = String(data.disclaimer);
        await loadQueue({ clearFeedback: false });
        if (stale()) return;
      }
      const okHtml = banner({
        tone: "pass",
        title: successTitle || "Revision queue updated",
        message: successMessage || state.disclaimer,
      });
      state.topFeedback = okHtml;
      if (requestId) state.cardFeedback.delete(requestId);
      ctx?.toast?.(successTitle || "Revision queue updated", "pass");
      render();
    } catch (err) {
      if (stale()) return;
      state.busy = false;
      const role = activeRoleOf(ctx);
      const errHtml = renderActionError(err, role, {
        context: "Revision request failed",
        requestId,
      });
      if (requestId) {
        state.cardFeedback.set(requestId, errHtml);
      } else {
        state.topFeedback = errHtml;
      }
      ctx?.toast?.(
        isConflictError(err)
          ? "Version conflict (HTTP 409) — reload queue"
          : isRbacError(err)
            ? `Access denied (HTTP ${err?.status || 403})`
            : err?.message || "Revision action failed",
        "danger",
      );
      render();
    }
  }

  function openPanel(requestId, mode) {
    const req = state.requests.find((r) => r.id === requestId);
    if (!req) return;
    if (state.activePanel?.requestId === requestId && state.activePanel?.mode === mode) {
      state.activePanel = null;
      render();
      return;
    }
    state.activePanel = { requestId, mode };
    if (mode === "approve") {
      state.panelDrafts.set(requestId, { confirmed: false, note: "", error: "" });
    } else if (mode === "reject") {
      state.panelDrafts.set(requestId, { reason: "", error: "" });
    } else if (mode === "correct") {
      state.panelDrafts.set(requestId, {
        prompt: req.prompt || "",
        constraints: req.constraints || "",
        note: "",
        error: "",
      });
    } else if (mode === "withdraw") {
      state.panelDrafts.set(requestId, { reason: "", error: "" });
    }
    render();
  }

  function render() {
    if (stale()) return;
    const role = activeRoleOf(ctx);

    if (state.loadError && !state.requests.length && !state.project) {
      stage.innerHTML = `
        <section class="rev-shell" data-revisions-root="true">
          ${renderActionError(state.loadError, role, {
            context: "Could not load engineering revisions",
            showRetry: true,
          })}
        </section>
      `;
      bindEvents();
      return;
    }

    const partDisplay = state.part?.name && state.part.name !== state.part.id
      ? `${state.part.name} · ${state.part.id}`
      : state.part?.id || "All project parts";
    const visibleRequests =
      state.statusFilter === "all"
        ? state.requests
        : state.requests.filter((r) => r.status === state.statusFilter);
    const knownParts = Array.from(
      new Map(state.requests.map((r) => [r.part_id, r.part_name || r.part_id])).entries(),
    );

    stage.innerHTML = `
      <section class="rev-shell" data-revisions-root="true" data-applies-changes="${state.appliesChanges ? "true" : "false"}">
        <header class="rev-header">
          <div class="rev-header-copy">
            <h2 class="rev-title">Revision requests</h2>
            <p class="rev-subtitle">
              ${state.project ? `<span>${esc(state.project)}</span> · ` : ""}
              <strong class="rev-scope-part">${esc(partDisplay)}</strong>
              ${role ? ` · <span class="mono">role: ${esc(role)}</span>` : ""}
            </p>
          </div>
          <div class="rev-header-actions">
            <button type="button" class="btn btn-subtle btn-sm" data-reload-queue ${state.loading || state.busy ? "disabled" : ""}>
              ${state.loading ? "Refreshing…" : "Refresh"}
            </button>
          </div>
        </header>

        <div class="rev-disclaimer" role="note" data-local-only-disclaimer="true">
          ${badge("Local .bomcad/ only", "info")}
          <span>${esc(state.disclaimer)}</span>
        </div>

        ${state.loadError ? renderActionError(state.loadError, role, { context: "Could not refresh revisions", showRetry: true }) : ""}
        ${state.topFeedback || ""}

        <form class="rev-composer card" data-new-request-form="true">
          <div class="card-header">
            <div>
              <h3 class="card-title">New revision request</h3>
              <div class="card-subtitle">Queue an instruction for a local agent. Source CAD and print files are never edited automatically.</div>
            </div>
            ${state.part?.id ? badge(state.part.id, "neutral") : ""}
          </div>
          <div class="card-body rev-form-body">
            ${!scopedTarget ? `
              <label class="rev-field">
                <span>Catalog part ID <span class="text-danger">*</span></span>
                <input type="text" name="part" data-draft-field="part" maxlength="128"
                  list="rev-known-parts" placeholder="e.g. PM-0003" value="${esc(state.draftPart)}" required ${state.busy ? "disabled" : ""}>
                ${knownParts.length ? `
                  <datalist id="rev-known-parts">
                    ${knownParts.map(([id, name]) => `<option value="${esc(id)}">${esc(name)}</option>`).join("")}
                  </datalist>
                ` : ""}
              </label>
            ` : ""}
            <label class="rev-field">
              <span>Revision prompt <span class="text-danger">*</span></span>
              <textarea name="prompt" rows="2" maxlength="${MAX_PROMPT_LEN}" data-draft-field="prompt"
                placeholder="e.g. Thicken bracket foot from 4 mm to 6 mm while preserving 0.20 mm pump clearance"
                required ${state.busy ? "disabled" : ""}>${esc(state.draftPrompt)}</textarea>
            </label>
            <label class="rev-field">
              <span>Constraints <span class="muted">(optional)</span></span>
              <input type="text" name="constraints" maxlength="${MAX_CONSTRAINTS_LEN}" data-draft-field="constraints"
                placeholder="e.g. Keep M4 hole pattern unchanged; slice PETG on A1 mini; zero interference"
                value="${esc(state.draftConstraints)}" ${state.busy ? "disabled" : ""}>
            </label>
            ${state.formError ? `<div class="rev-inline-error" role="alert">${esc(state.formError)}</div>` : ""}
            <div class="rev-form-footer">
              <span class="rev-form-hint muted">Stored in <code>.bomcad/revisions.sqlite</code> · <code>applies_changes: false</code></span>
              <button type="submit" class="btn btn-primary" data-submit-request="true" ${state.busy ? "disabled" : ""}>
                ${state.busy ? "Submitting…" : "Queue revision request"}
              </button>
            </div>
          </div>
        </form>

        <div class="rev-toolbar">
          <div class="rev-filters" role="group" aria-label="Filter revision requests by status">
            ${STATUS_ORDER.map((key) => {
              const count = key === "all" ? state.counts.total : state.counts[key] || 0;
              const label = key === "all" ? "All" : revisionStatusMeta(key).label;
              const active = state.statusFilter === key;
              return `
                <button type="button" class="rev-filter-btn" data-filter-status="${esc(key)}" aria-pressed="${active ? "true" : "false"}">
                  <span>${esc(label)}</span>
                  <span class="rev-filter-count mono">${esc(fmtNum(count, 0))}</span>
                </button>
              `;
            }).join("")}
          </div>
        </div>

        <div class="rev-queue" data-revisions-queue="true">
          ${visibleRequests.length
            ? visibleRequests
                .map((req) =>
                  renderRequestCard(req, {
                    activePanel: state.activePanel,
                    panelDraft: state.panelDrafts.get(req.id) || null,
                    cardFeedback: state.cardFeedback.get(req.id) || "",
                    disclaimer: state.disclaimer,
                    busy: state.busy,
                  }),
                )
                .join("")
            : state.requests.length
              ? emptyState("No requests in this status", "Select All to inspect every revision request in the queue.")
              : emptyState(
                  "No revision requests yet",
                  "Submit a revision prompt above to add a request to this project's .bomcad/ queue for a local agent.",
                )}
        </div>
      </section>
    `;

    bindEvents();
  }

  function bindEvents() {
    stage.querySelectorAll("[data-reload-queue]").forEach((btn) => {
      btn.addEventListener("click", () => {
        void loadQueue({ clearFeedback: true });
      });
    });

    stage.querySelectorAll("[data-filter-status]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.statusFilter = btn.dataset.filterStatus || "all";
        render();
      });
    });

    stage.querySelectorAll("[data-draft-field]").forEach((el) => {
      el.addEventListener("input", () => {
        const field = el.dataset.draftField;
        if (field === "part") state.draftPart = el.value;
        else if (field === "prompt") state.draftPrompt = el.value;
        else if (field === "constraints") state.draftConstraints = el.value;
      });
    });

    const newForm = stage.querySelector("[data-new-request-form]");
    if (newForm) {
      newForm.addEventListener("submit", (ev) => {
        ev.preventDefault();
        if (state.busy) return;
        const partInput = newForm.querySelector('[data-draft-field="part"]');
        const promptInput = newForm.querySelector('[data-draft-field="prompt"]');
        const constraintsInput = newForm.querySelector('[data-draft-field="constraints"]');
        if (partInput) state.draftPart = partInput.value;
        if (promptInput) state.draftPrompt = promptInput.value;
        if (constraintsInput) state.draftConstraints = constraintsInput.value;

        const partId = (scopedTarget?.id || state.draftPart || "").trim();
        const prompt = (state.draftPrompt || "").trim();
        const constraints = (state.draftConstraints || "").trim();
        if (!partId) {
          state.formError = "Enter a catalog part ID before submitting a revision request.";
          render();
          return;
        }
        if (!prompt) {
          state.formError = "Enter a revision prompt describing the requested change.";
          render();
          return;
        }
        const body = { action: "request", part: partId, prompt };
        if (constraints) body.constraints = constraints;
        void runMutation(body, {
          clearForm: true,
          successTitle: "Revision request queued",
          successMessage: `Added pending revision request for ${partId} in .bomcad/ only (source files untouched).`,
        });
      });
    }

    stage.querySelectorAll("[data-rev-action]").forEach((btn) => {
      btn.addEventListener("click", () => {
        if (state.busy) return;
        openPanel(btn.dataset.requestId, btn.dataset.revAction);
      });
    });

    stage.querySelectorAll("[data-cancel-panel]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.activePanel = null;
        render();
      });
    });

    stage.querySelectorAll("[data-panel-field]").forEach((el) => {
      el.addEventListener("input", () => {
        const reqId = el.dataset.requestId;
        const field = el.dataset.panelField;
        const draft = state.panelDrafts.get(reqId) || {};
        draft[field] = el.value;
        draft.error = "";
        state.panelDrafts.set(reqId, draft);
      });
    });

    stage.querySelectorAll("[data-approve-confirm]").forEach((cb) => {
      cb.addEventListener("change", () => {
        const reqId = cb.dataset.requestId;
        const draft = state.panelDrafts.get(reqId) || {};
        draft.confirmed = Boolean(cb.checked);
        draft.error = "";
        state.panelDrafts.set(reqId, draft);
        const submitBtn = Array.from(stage.querySelectorAll("[data-confirm-approve]"))
          .find((el) => el.dataset.confirmApprove === reqId);
        if (submitBtn) submitBtn.disabled = !draft.confirmed || state.busy;
      });
    });

    stage.querySelectorAll("[data-panel-form]").forEach((form) => {
      form.addEventListener("submit", (ev) => {
        ev.preventDefault();
        if (state.busy) return;
        const mode = form.dataset.panelForm;
        const reqId = form.dataset.requestId;
        const req = state.requests.find((r) => r.id === reqId);
        if (!req) return;
        const proposal = activeProposalOf(req);
        const draft = state.panelDrafts.get(reqId) || {};

        // Synchronize live values in case tests mutate `.value` / `.checked` directly before submit.
        const fieldEls = form.querySelectorAll?.("[data-panel-field]") || [];
        for (const el of fieldEls) {
          if (el.dataset?.panelField) draft[el.dataset.panelField] = el.value;
        }
        const confirmCb = form.querySelector?.("[data-approve-confirm]");
        if (confirmCb) draft.confirmed = Boolean(confirmCb.checked);

        if (mode === "approve") {
          if (!draft.confirmed) {
            draft.error = "Explicit human confirmation is required before recording approval.";
            state.panelDrafts.set(reqId, draft);
            render();
            return;
          }
          if (!proposal?.id || !proposal?.content_digest) {
            draft.error = "No verified proposal digest is active on this request. Reload the queue.";
            state.panelDrafts.set(reqId, draft);
            render();
            return;
          }
          const body = {
            action: "approve",
            part: req.part_id,
            id: req.id,
            expected_version: req.version,
            confirm: true,
            proposal_id: proposal.id,
            proposal_digest: proposal.content_digest,
          };
          const note = String(draft.note || "").trim();
          if (note) body.note = note;
          void runMutation(body, {
            requestId: req.id,
            successTitle: `Approved ${req.id}`,
            successMessage: "Approval recorded in .bomcad/ only (applies_changes: false). Project source files were not modified.",
          });
          return;
        }

        if (mode === "reject") {
          const reason = String(draft.reason || "").trim();
          if (!reason) {
            draft.error = "Enter a rejection reason before recording rejection.";
            state.panelDrafts.set(reqId, draft);
            render();
            return;
          }
          const body = {
            action: "reject",
            part: req.part_id,
            id: req.id,
            expected_version: req.version,
            reason,
          };
          if (proposal?.id) body.proposal_id = proposal.id;
          if (proposal?.content_digest) body.proposal_digest = proposal.content_digest;
          void runMutation(body, {
            requestId: req.id,
            successTitle: `Rejected ${req.id}`,
            successMessage: "Rejection recorded in .bomcad/ only. You may correct and re-queue this request.",
          });
          return;
        }

        if (mode === "correct") {
          const prompt = String(draft.prompt || "").trim();
          const constraints = String(draft.constraints || "").trim();
          const note = String(draft.note || "").trim();
          if (!prompt) {
            draft.error = "Updated prompt must not be empty.";
            state.panelDrafts.set(reqId, draft);
            render();
            return;
          }
          const body = {
            action: "correct",
            part: req.part_id,
            id: req.id,
            expected_version: req.version,
            prompt,
            constraints,
          };
          if (note) body.note = note;
          void runMutation(body, {
            requestId: req.id,
            successTitle: `Corrected ${req.id}`,
            successMessage: "Correction saved and request returned to Pending for a fresh local-agent proposal.",
          });
          return;
        }

        if (mode === "withdraw") {
          const reason = String(draft.reason || "").trim();
          const body = {
            action: "withdraw",
            part: req.part_id,
            id: req.id,
            expected_version: req.version,
          };
          if (reason) body.reason = reason;
          void runMutation(body, {
            requestId: req.id,
            successTitle: `Withdrew ${req.id}`,
            successMessage: "Request withdrawn in .bomcad/ only.",
          });
        }
      });
    });

    stage.querySelectorAll("[data-copy-digest]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        const digest = btn.dataset.copyDigest || "";
        if (!digest) return;
        try {
          if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
            await navigator.clipboard.writeText(digest);
            ctx?.toast?.("Copied SHA-256 proposal digest", "pass");
          }
        } catch {
          ctx?.toast?.("Could not copy digest to clipboard", "danger");
        }
      });
    });
  }

  await loadQueue();
  return cleanup;
}
