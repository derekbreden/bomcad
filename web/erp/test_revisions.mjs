// Unit & interaction tests for shared Engineering Agent Revisions UI
// (`web/erp/views/revisions.js`, `web/erp/revisions.css`, `web/erp/lib/api.js`, `web/erp/index.html`).

import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { ApiError, BomcadApiClient } from "./lib/api.js";
import {
  formatClearanceMm,
  formatDurationMinutes,
  formatGrams,
  renderRevisions,
} from "./views/revisions.js";

const ERP_ROOT = path.dirname(fileURLToPath(import.meta.url));
const ALLOWED_POST_KEYS = new Set([
  "action",
  "part",
  "id",
  "expected_version",
  "prompt",
  "constraints",
  "note",
  "reason",
  "confirm",
  "proposal_id",
  "proposal_digest",
]);

const SAMPLE_DIGEST =
  "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
const SAMPLE_DIGEST_V2 =
  "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

// --- Lightweight Dependency-Free DOM Harness ---

const VOID_TAGS = new Set(["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"]);

function unescapeHtml(str) {
  return String(str)
    .replaceAll("&quot;", '"')
    .replaceAll("&#39;", "'")
    .replaceAll("&lt;", "<")
    .replaceAll("&gt;", ">")
    .replaceAll("&amp;", "&");
}

function makeNode(tag, attrs = {}) {
  const attributes = new Map();
  const dataset = {};
  for (const [k, v] of Object.entries(attrs)) {
    const key = k.toLowerCase();
    const val = v === true ? "" : unescapeHtml(v);
    attributes.set(key, val);
    if (key.startsWith("data-")) {
      const camel = key.slice(5).replace(/-([a-z])/g, (_, c) => c.toUpperCase());
      dataset[camel] = val;
    }
  }
  const listeners = new Map();
  const node = {
    tagName: tag.toUpperCase(),
    attributes,
    dataset,
    children: [],
    parentNode: null,
    textContent: "",
    disabled: attributes.has("disabled"),
    checked: attributes.has("checked"),
    value: attributes.get("value") ?? "",
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    async trigger(type, extra = {}) {
      let prevented = false;
      const ev = {
        type,
        target: node,
        currentTarget: node,
        preventDefault() {
          prevented = true;
        },
        get defaultPrevented() {
          return prevented;
        },
        ...extra,
      };
      for (const fn of listeners.get(type) || []) {
        await fn(ev);
      }
      return ev;
    },
    getAttribute(k) {
      const key = k.toLowerCase();
      return attributes.has(key) ? attributes.get(key) : null;
    },
    setAttribute(k, v) {
      const key = k.toLowerCase();
      attributes.set(key, String(v));
      if (key === "disabled") node.disabled = true;
      if (key === "checked") node.checked = true;
      if (key.startsWith("data-")) {
        const camel = key.slice(5).replace(/-([a-z])/g, (_, c) => c.toUpperCase());
        dataset[camel] = String(v);
      }
    },
    matches(selector) {
      return matchesSimpleSelector(node, selector);
    },
    querySelector(selector) {
      return queryAll(node, selector)[0] || null;
    },
    querySelectorAll(selector) {
      return queryAll(node, selector);
    },
  };
  return node;
}

function matchesSimpleSelector(node, selector) {
  const s = selector.trim();
  if (!s) return false;
  let rest = s;
  const tagMatch = rest.match(/^[a-zA-Z][a-zA-Z0-9-]*/);
  if (tagMatch) {
    if (node.tagName !== tagMatch[0].toUpperCase()) return false;
    rest = rest.slice(tagMatch[0].length);
  }
  while (rest.length > 0) {
    if (rest.startsWith("#")) {
      const m = rest.match(/^#([a-zA-Z0-9_-]+)/);
      if (!m || node.getAttribute("id") !== m[1]) return false;
      rest = rest.slice(m[0].length);
    } else if (rest.startsWith(".")) {
      const m = rest.match(/^\.([a-zA-Z0-9_-]+)/);
      const classes = (node.getAttribute("class") || "").split(/\s+/);
      if (!m || !classes.includes(m[1])) return false;
      rest = rest.slice(m[0].length);
    } else if (rest.startsWith("[")) {
      const m = rest.match(/^\[([a-zA-Z0-9_-]+)(?:=(?:"([^"]*)"|'([^']*)'|([^\]]*)))?\]/);
      if (!m) return false;
      const attrName = m[1].toLowerCase();
      const expected = m[2] ?? m[3] ?? m[4];
      if (!node.attributes.has(attrName)) return false;
      if (expected !== undefined && node.attributes.get(attrName) !== expected) return false;
      rest = rest.slice(m[0].length);
    } else {
      return false;
    }
  }
  return true;
}

function queryAll(root, selector) {
  const parts = selector.trim().split(/\s+/);
  const out = [];
  function walk(el, ancestors) {
    for (const child of el.children) {
      const chain = [...ancestors, child];
      if (parts.length === 1) {
        if (matchesSimpleSelector(child, parts[0])) out.push(child);
      } else if (matchesSimpleSelector(child, parts[parts.length - 1])) {
        let idx = parts.length - 2;
        for (let i = ancestors.length - 1; i >= 0 && idx >= 0; i -= 1) {
          if (matchesSimpleSelector(ancestors[i], parts[idx])) idx -= 1;
        }
        if (idx < 0) out.push(child);
      }
      walk(child, chain);
    }
  }
  walk(root, []);
  return out;
}

function parseAttributes(attrText) {
  const attrs = {};
  const re = /([a-zA-Z_:][a-zA-Z0-9_.:-]*)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/g;
  for (const m of attrText.matchAll(re)) {
    attrs[m[1]] = m[2] ?? m[3] ?? m[4] ?? true;
  }
  return attrs;
}

function parseHtmlInto(root, html) {
  root.children = [];
  const stack = [root];
  const tokenRe = /<!--[\s\S]*?-->|<\/([a-zA-Z][a-zA-Z0-9-]*)\s*>|<([a-zA-Z][a-zA-Z0-9-]*)((?:\s+[^<>]*?)?)\s*(\/?)>|([^<]+)/g;
  for (const m of html.matchAll(tokenRe)) {
    const [, closeTag, openTag, attrText, selfClose, text] = m;
    const parent = stack[stack.length - 1];
    if (text !== undefined) {
      const decoded = unescapeHtml(text);
      parent.textContent += decoded;
      if (parent.tagName === "TEXTAREA") {
        parent.value += decoded;
      }
      continue;
    }
    if (closeTag) {
      const target = closeTag.toUpperCase();
      for (let i = stack.length - 1; i >= 1; i -= 1) {
        if (stack[i].tagName === target) {
          stack.length = i;
          break;
        }
      }
      continue;
    }
    if (openTag) {
      const lower = openTag.toLowerCase();
      const node = makeNode(lower, parseAttributes(attrText || ""));
      node.parentNode = parent;
      parent.children.push(node);
      if (!selfClose && !VOID_TAGS.has(lower)) {
        stack.push(node);
      }
    }
  }
}

function makeStage() {
  const root = makeNode("main");
  let rawHtml = "";
  return {
    get innerHTML() {
      return rawHtml;
    },
    set innerHTML(val) {
      rawHtml = String(val);
      parseHtmlInto(root, rawHtml);
    },
    querySelector(sel) {
      return root.querySelector(sel);
    },
    querySelectorAll(sel) {
      return root.querySelectorAll(sel);
    },
  };
}

function flush() {
  return new Promise((resolve) => setTimeout(resolve, 10));
}

function makePumpBracketProposal(overrides = {}) {
  return {
    id: "PROP-0001",
    request_id: "REV-0001",
    part_id: "PM-0003",
    proposal_number: 1,
    agent_name: "pump-bracket-worker",
    summary: "Thicken bracket foot from 4 mm to 6 mm",
    rationale: "Increases base stiffness while keeping M4 screw clearances and pump gap unchanged.",
    affected_files: [
      "pump_mount.py",
      "cad/pump-mount.mesh",
      "cad/bracket.stl",
      "prints/bracket.gcode.3mf",
      "parts.json",
      "docs/assembly.pdf",
    ],
    fit: {
      status: "pass",
      summary: "All declared fits remain within clearance bounds with zero overlap.",
      min_clearance_mm: 0.2,
      target_range_mm: "0.05 to 0.30 mm",
      interference_mm3: 0.0,
      pairs: [
        { a: "pump", b: "bracket", gap_mm: 0.2, state: "fits" },
        { a: "cover", b: "pump", gap_mm: 1.5, state: "fits" },
      ],
    },
    slice: {
      status: "current",
      summary: "Fresh offline slice via BambuStudio 02.08.02.61 on A1 mini 0.4 mm nozzle.",
      printer: "Bambu Lab A1 mini 0.4 nozzle",
      material: "Bambu PETG Basic",
      layers: 174,
      print_time_minutes: 41.3,
      filament_grams: 11.2,
      slice_fresh: true,
      slicer_version: "02.08.02.61",
    },
    cost: {
      status: "within_budget",
      summary: "Additional 2.39 g PETG filament adds $0.06 to unit material cost.",
      currency: "USD",
      current_unit_cost: 52.62,
      proposed_unit_cost: 52.68,
      delta_unit_cost: 0.06,
      lead_time_days: 4,
      notes: "No tooling change required.",
    },
    content_digest: SAMPLE_DIGEST,
    created_at: "2026-12-12T22:15:00Z",
    ...overrides,
  };
}

function makeProposedRequest(overrides = {}) {
  const proposal = overrides.latest_proposal !== undefined
    ? overrides.latest_proposal
    : makePumpBracketProposal();
  return {
    id: "REV-0001",
    part_id: "PM-0003",
    part_name: "Bracket",
    status: "proposed",
    version: 2,
    prompt: "Thicken bracket foot from 4 mm to 6 mm",
    constraints: "Preserve 0.20 mm pump fit and M4 mounting holes",
    requested_by: "workbench-engineer",
    requested_role: "engineer",
    proposal_id: proposal?.id || null,
    proposal_digest: proposal?.content_digest || null,
    decision_by: null,
    decision_role: null,
    decision_note: null,
    decision_at: null,
    created_at: "2026-12-12T22:10:00Z",
    updated_at: "2026-12-12T22:15:00Z",
    latest_proposal: proposal,
    proposals: proposal ? [proposal] : [],
    history: [
      {
        seq: 1,
        request_id: "REV-0001",
        part_id: "PM-0003",
        event_type: "requested",
        from_status: null,
        to_status: "pending",
        request_version: 1,
        actor: "workbench-engineer",
        actor_role: "engineer",
        proposal_id: null,
        proposal_digest: null,
        note: "Thicken bracket foot from 4 mm to 6 mm",
        created_at: "2026-12-12T22:10:00Z",
      },
      {
        seq: 2,
        request_id: "REV-0001",
        part_id: "PM-0003",
        event_type: "proposed",
        from_status: "pending",
        to_status: "proposed",
        request_version: 2,
        actor: "pump-bracket-worker",
        actor_role: "agent",
        proposal_id: proposal?.id || null,
        proposal_digest: proposal?.content_digest || null,
        note: "Thicken bracket foot from 4 mm to 6 mm",
        created_at: "2026-12-12T22:15:00Z",
      },
    ],
    ...overrides,
  };
}

function makeQueuePayload(requests, part = { id: "PM-0003", name: "Bracket", kind: "made" }) {
  const counts = { total: requests.length, pending: 0, proposed: 0, approved: 0, rejected: 0, withdrawn: 0 };
  for (const r of requests) {
    if (r.status in counts) counts[r.status] += 1;
  }
  return {
    project: "Pump mount",
    part,
    applies_changes: false,
    disclaimer:
      "Decisions are recorded in .bomcad/ only. Approving a proposal does not modify project source files or execute local commands.",
    counts,
    requests,
  };
}

function assertStrictPostKeys(body) {
  for (const key of Object.keys(body)) {
    assert.ok(ALLOWED_POST_KEYS.has(key), `Unexpected POST body key '${key}' (violates deny_unknown_fields)`);
  }
}

// --- Tests ---

test("Static contract: revisions.js import allowlist, revisions.css tokens/breakpoints, index.html registration, and api.js helpers", async () => {
  const jsSource = fs.readFileSync(path.join(ERP_ROOT, "views/revisions.js"), "utf8");
  const imports = [...jsSource.matchAll(/import\s+[\s\S]*?\s+from\s+["']([^"']+)["']/g)].map((m) => m[1]);
  assert.ok(imports.length >= 1, "revisions.js must import shared lib helpers");
  const allowedImports = new Set(["../lib/api.js", "../lib/format.js", "../lib/ui.js"]);
  for (const spec of imports) {
    assert.ok(allowedImports.has(spec), `Disallowed import '${spec}' in revisions.js`);
  }
  assert.ok(!/localStorage|sessionStorage|window\.confirm|window\.alert|window\.prompt/.test(jsSource),
    "revisions.js must not rely on storage or modal browser dialogs blocked in sandboxed frames");

  const cssSource = fs.readFileSync(path.join(ERP_ROOT, "revisions.css"), "utf8");
  let depth = 0;
  for (const ch of cssSource) {
    if (ch === "{") depth += 1;
    else if (ch === "}") depth -= 1;
    assert.ok(depth >= 0, "Unexpected closing brace in revisions.css");
  }
  assert.equal(depth, 0, "Unbalanced braces in revisions.css");
  assert.ok(cssSource.includes("container: revisions / inline-size;"), "Missing revisions container query");
  assert.ok(cssSource.includes("@container revisions (max-width: 560px)"), "Missing 390px phone container breakpoint");
  assert.ok(cssSource.includes("min-height: 44px;"), "Missing >=44px touch target rule");
  assert.ok(cssSource.includes('[data-density="dense"]'), "Missing dense mode rules");

  const htmlSource = fs.readFileSync(path.join(ERP_ROOT, "index.html"), "utf8");
  assert.ok(
    htmlSource.includes('<link data-asset="revisions.css" rel="stylesheet" href="./revisions.css">'),
    "index.html must register revisions.css with data-asset",
  );

  // Verify BomcadApiClient helper URLs & headers
  const fetched = [];
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (url, opts) => {
    fetched.push({ url, opts });
    return {
      ok: true,
      status: 200,
      headers: new Headers({ "content-type": "application/json" }),
      async json() {
        return { ok: true, data: makeQueuePayload([]) };
      },
    };
  };
  try {
    const client = new BomcadApiClient({ baseUrl: "http://127.0.0.1:3480", getRole: () => "engineer" });
    await client.engineeringRevisions("PM-0003");
    await client.engineeringRevisions("");
    await client.postEngineeringRevision({ action: "request", part: "PM-0003", prompt: "Thicken foot to 6 mm" });
    assert.equal(fetched[0].url, "http://127.0.0.1:3480/api/engineering/revisions?part=PM-0003");
    assert.equal(fetched[0].opts.headers["X-Bomcad-Role"], "engineer");
    assert.equal(fetched[1].url, "http://127.0.0.1:3480/api/engineering/revisions");
    assert.equal(fetched[2].url, "http://127.0.0.1:3480/api/engineering/revisions");
    assert.equal(fetched[2].opts.method, "POST");
    assert.deepEqual(JSON.parse(fetched[2].opts.body), {
      action: "request",
      part: "PM-0003",
      prompt: "Thicken foot to 6 mm",
    });
  } finally {
    globalThis.fetch = origFetch;
  }

  // Pure formatting helper sanity checks
  assert.equal(formatClearanceMm(0.2), "0.20 mm");
  assert.equal(formatDurationMinutes(41.3), "41m 18s");
  assert.equal(formatDurationMinutes(60), "1h 0m");
  assert.equal(formatGrams(11.2), "11.20 g");
});

test("Request creation validates prompt, posts strict payload, updates queue, and shows local-only .bomcad/ disclaimer", async () => {
  const getCalls = [];
  const postCalls = [];
  const toasts = [];
  const stage = makeStage();
  let requests = [];

  const ctx = {
    role: "engineer",
    toast: (msg, tone) => toasts.push({ msg, tone }),
    api: {
      async engineeringRevisions(part) {
        getCalls.push(part);
        return makeQueuePayload(requests);
      },
      async postEngineeringRevision(body) {
        assertStrictPostKeys(body);
        postCalls.push(body);
        const created = {
          id: "REV-NEW-1",
          part_id: body.part,
          part_name: "Bracket",
          status: "pending",
          version: 1,
          prompt: body.prompt,
          constraints: body.constraints || "",
          requested_by: "workbench-engineer",
          requested_role: "engineer",
          proposal_id: null,
          proposal_digest: null,
          decision_by: null,
          decision_role: null,
          decision_note: null,
          decision_at: null,
          created_at: "2026-12-12T22:20:00Z",
          updated_at: "2026-12-12T22:20:00Z",
          latest_proposal: null,
          proposals: [],
          history: [],
        };
        requests = [created];
        return {
          ...makeQueuePayload(requests),
          action: "request",
          request: created,
        };
      },
    },
  };

  const cleanup = await renderRevisions(stage, ctx, () => false, { id: "PM-0003", name: "Bracket" });
  assert.deepEqual(getCalls, ["PM-0003"]);
  assert.ok(stage.innerHTML.includes('data-applies-changes="false"'));
  assert.ok(stage.innerHTML.includes("Decisions are recorded in .bomcad/ only."));
  assert.ok(stage.innerHTML.includes("No revision requests yet"));

  // Blank prompt blocked client-side
  const form0 = stage.querySelector("[data-new-request-form]");
  await form0.trigger("submit");
  assert.equal(postCalls.length, 0, "Blank prompt must not POST");
  assert.ok(stage.innerHTML.includes("Enter a revision prompt"));

  // Valid prompt + constraints
  const form1 = stage.querySelector("[data-new-request-form]");
  const promptEl = form1.querySelector('[data-draft-field="prompt"]');
  const constraintsEl = form1.querySelector('[data-draft-field="constraints"]');
  promptEl.value = "Thicken bracket foot from 4 mm to 6 mm";
  await promptEl.trigger("input");
  constraintsEl.value = "Keep 0.20 mm pump clearance and M4 hole spacing";
  await constraintsEl.trigger("input");
  await form1.trigger("submit");
  await flush();

  assert.equal(postCalls.length, 1);
  assert.deepEqual(postCalls[0], {
    action: "request",
    part: "PM-0003",
    prompt: "Thicken bracket foot from 4 mm to 6 mm",
    constraints: "Keep 0.20 mm pump clearance and M4 hole spacing",
  });
  assert.ok(stage.innerHTML.includes("REV-NEW-1"));
  assert.ok(stage.innerHTML.includes("Awaiting local agent proposal"));
  assert.ok(toasts.some((t) => t.tone === "pass"));
  cleanup();
});

test("Proposal evidence renders Fit, Slice, Cost, affected files, SHA-256 digest, status badges, and status filter", async () => {
  const stage = makeStage();
  const proposedReq = makeProposedRequest();
  const approvedReq = makeProposedRequest({
    id: "REV-0002",
    status: "approved",
    version: 3,
    decision_by: "workbench-engineer",
    decision_role: "engineer",
    decision_note: "Verified fit and slice metrics",
    decision_at: "2026-12-12T22:25:00Z",
  });
  const withdrawnReq = makeProposedRequest({
    id: "REV-0003",
    status: "withdrawn",
    version: 2,
    latest_proposal: null,
    proposals: [],
  });

  const ctx = {
    role: "engineer",
    api: {
      async engineeringRevisions() {
        return makeQueuePayload([proposedReq, approvedReq, withdrawnReq]);
      },
    },
  };

  const cleanup = await renderRevisions(stage, ctx, () => false, { id: "PM-0003" });
  const html = stage.innerHTML;

  // Fit evidence
  assert.ok(html.includes("0.20 mm"), "Min clearance rendered");
  assert.ok(html.includes("0.0 mm³"), "Interference rendered");
  assert.ok(html.includes("0.05 to 0.30 mm"), "Target range rendered");
  assert.ok(html.includes("pump ↔ bracket"), "Fit pair 1 rendered");
  assert.ok(html.includes("cover ↔ pump"), "Fit pair 2 rendered");
  assert.ok(html.includes("1.50 mm"), "Fit pair 2 gap rendered");

  // Slice evidence
  assert.ok(html.includes("174"), "Slice layers rendered");
  assert.ok(html.includes("41m 18s"), "Slice duration rendered");
  assert.ok(html.includes("11.20 g"), "Slice filament grams rendered");
  assert.ok(html.includes("02.08.02.61"), "Slicer version rendered");
  assert.ok(html.includes("Fresh"), "Slice freshness rendered");

  // Cost evidence
  assert.ok(html.includes("$52.62 USD"), "Current unit cost rendered");
  assert.ok(html.includes("$52.68 USD"), "Proposed unit cost rendered");
  assert.ok(html.includes("+$0.06 USD"), "Delta unit cost rendered");

  // Affected files & SHA-256 digest
  assert.ok(html.includes("pump_mount.py"));
  assert.ok(html.includes("prints/bracket.gcode.3mf"));
  assert.ok(html.includes(`data-proposal-digest="${SAMPLE_DIGEST}"`), "SHA-256 digest attribute rendered");
  assert.ok(html.includes(SAMPLE_DIGEST), "Full SHA-256 digest preview rendered");

  // Filter to approved only
  const approvedFilter = stage.querySelector('[data-filter-status="approved"]');
  await approvedFilter.trigger("click");
  assert.ok(stage.innerHTML.includes("REV-0002"));
  assert.ok(!stage.innerHTML.includes('data-request-card="REV-0001"'));
  assert.ok(!stage.innerHTML.includes('data-request-card="REV-0003"'));
  cleanup();
});

test("Explicit human confirmation guard on Approve, plus Reject, Correct, and Withdraw actions", async () => {
  const postCalls = [];
  const stage = makeStage();
  let req = makeProposedRequest();

  const ctx = {
    role: "engineer",
    toast() {},
    api: {
      async engineeringRevisions() {
        return makeQueuePayload([req]);
      },
      async postEngineeringRevision(body) {
        assertStrictPostKeys(body);
        postCalls.push(body);
        if (body.action === "approve") {
          req = {
            ...req,
            status: "approved",
            version: req.version + 1,
            decision_by: "workbench-engineer",
            decision_role: "engineer",
            decision_note: body.note || null,
            decision_at: "2026-12-12T22:30:00Z",
          };
        } else if (body.action === "reject") {
          req = {
            ...req,
            status: "rejected",
            version: req.version + 1,
            decision_by: "workbench-engineer",
            decision_role: "engineer",
            decision_note: body.reason,
            decision_at: "2026-12-12T22:31:00Z",
          };
        } else if (body.action === "correct") {
          req = {
            ...req,
            status: "pending",
            version: req.version + 1,
            prompt: body.prompt,
            constraints: body.constraints || "",
            proposal_id: null,
            proposal_digest: null,
            latest_proposal: null,
          };
        } else if (body.action === "withdraw") {
          req = {
            ...req,
            status: "withdrawn",
            version: req.version + 1,
            decision_note: body.reason || null,
          };
        }
        return { ...makeQueuePayload([req]), action: body.action, request: req };
      },
    },
  };

  const cleanup = await renderRevisions(stage, ctx, () => false, { id: "PM-0003" });

  // 1) Open Approve panel — button starts disabled & unconfirmed submit is blocked
  await stage.querySelector('[data-rev-action="approve"]').trigger("click");
  const confirmBtnBefore = stage.querySelector('[data-confirm-approve="REV-0001"]');
  assert.equal(confirmBtnBefore.disabled, true, "Approve button must be disabled before checkbox confirmation");
  await stage.querySelector('[data-panel-form="approve"]').trigger("submit");
  assert.equal(postCalls.length, 0, "Unconfirmed approve submit must never POST");
  assert.ok(stage.innerHTML.includes("Explicit human confirmation is required"));

  // 2) Check confirmation + add note -> POST includes confirm: true, expected_version, proposal_id, proposal_digest
  const cb = stage.querySelector('[data-approve-confirm="true"]');
  cb.checked = true;
  await cb.trigger("change");
  assert.equal(stage.querySelector('[data-confirm-approve="REV-0001"]').disabled, false);
  const noteInput = stage.querySelector('[data-panel-field="note"]');
  noteInput.value = "Looks solid; zero interference";
  await noteInput.trigger("input");
  await stage.querySelector('[data-panel-form="approve"]').trigger("submit");
  await flush();

  assert.equal(postCalls.length, 1);
  assert.deepEqual(postCalls[0], {
    action: "approve",
    part: "PM-0003",
    id: "REV-0001",
    expected_version: 2,
    confirm: true,
    proposal_id: "PROP-0001",
    proposal_digest: SAMPLE_DIGEST,
    note: "Looks solid; zero interference",
  });
  assert.ok(stage.innerHTML.includes("Recorded in <code>.bomcad/</code> only"));
  cleanup();

  // 3) Reject requires non-empty reason, then Correct, then Withdraw
  req = makeProposedRequest();
  const stage2 = makeStage();
  const cleanup2 = await renderRevisions(stage2, ctx, () => false, { id: "PM-0003" });
  await stage2.querySelector('[data-rev-action="reject"]').trigger("click");
  await stage2.querySelector('[data-panel-form="reject"]').trigger("submit");
  assert.equal(postCalls.length, 1, "Blank reject reason must not POST");
  assert.ok(stage2.innerHTML.includes("Enter a rejection reason"));

  const rejectReason = stage2.querySelector('[data-panel-field="reason"]');
  rejectReason.value = "Foot fillet radius should be 1.5 mm";
  await rejectReason.trigger("input");
  await stage2.querySelector('[data-panel-form="reject"]').trigger("submit");
  await flush();
  assert.equal(postCalls.length, 2);
  assert.deepEqual(postCalls[1], {
    action: "reject",
    part: "PM-0003",
    id: "REV-0001",
    expected_version: 2,
    reason: "Foot fillet radius should be 1.5 mm",
    proposal_id: "PROP-0001",
    proposal_digest: SAMPLE_DIGEST,
  });

  // Correct rejected request -> returns to pending v4
  await stage2.querySelector('[data-rev-action="correct"]').trigger("click");
  const corrPrompt = stage2.querySelector('[data-panel-field="prompt"]');
  corrPrompt.value = "Thicken bracket foot to 6 mm with 1.5 mm inner fillet";
  await corrPrompt.trigger("input");
  await stage2.querySelector('[data-panel-form="correct"]').trigger("submit");
  await flush();
  assert.equal(postCalls.length, 3);
  assert.equal(postCalls[2].action, "correct");
  assert.equal(postCalls[2].expected_version, 3);
  assert.equal(postCalls[2].prompt, "Thicken bracket foot to 6 mm with 1.5 mm inner fillet");

  // Withdraw pending request -> withdrawn v5
  await stage2.querySelector('[data-rev-action="withdraw"]').trigger("click");
  const withdrawReason = stage2.querySelector('[data-panel-field="reason"]');
  withdrawReason.value = "Merged into next assembly release";
  await withdrawReason.trigger("input");
  await stage2.querySelector('[data-panel-form="withdraw"]').trigger("submit");
  await flush();
  assert.equal(postCalls.length, 4);
  assert.deepEqual(postCalls[3], {
    action: "withdraw",
    part: "PM-0003",
    id: "REV-0001",
    expected_version: 4,
    reason: "Merged into next assembly release",
  });
  cleanup2();
});

test("CAS HTTP 409 conflict displays reload prompt and reloads latest version/proposal", async () => {
  const stage = makeStage();
  let getCount = 0;

  const ctx = {
    role: "engineer",
    toast() {},
    api: {
      async engineeringRevisions() {
        getCount += 1;
        if (getCount === 1) {
          return makeQueuePayload([makeProposedRequest({ version: 2 })]);
        }
        const newerProposal = makePumpBracketProposal({
          id: "PROP-0002",
          proposal_number: 2,
          summary: "Updated 6 mm foot with revised chamfer",
          content_digest: SAMPLE_DIGEST_V2,
        });
        return makeQueuePayload([
          makeProposedRequest({
            version: 3,
            proposal_id: "PROP-0002",
            proposal_digest: SAMPLE_DIGEST_V2,
            latest_proposal: newerProposal,
            proposals: [newerProposal],
          }),
        ]);
      },
      async postEngineeringRevision() {
        throw new ApiError(
          "Revision request changed concurrently (expected version 2, current version 3). Refresh and try again.",
          { status: 409, endpoint: "/api/engineering/revisions", role: "engineer" },
        );
      },
    },
  };

  const cleanup = await renderRevisions(stage, ctx, () => false, { id: "PM-0003" });
  await stage.querySelector('[data-rev-action="approve"]').trigger("click");
  const cb = stage.querySelector('[data-approve-confirm="true"]');
  cb.checked = true;
  await cb.trigger("change");
  await stage.querySelector('[data-panel-form="approve"]').trigger("submit");
  await flush();

  assert.ok(stage.querySelector('[data-conflict-banner="true"]'), "CAS 409 conflict banner must render");
  assert.ok(stage.innerHTML.includes("Version conflict (HTTP 409)"));
  assert.ok(stage.innerHTML.includes("expected version 2, current version 3"));

  // Click Reload latest queue button inside the conflict banner
  const reloadBtn = stage.querySelector('[data-conflict-banner="true"] [data-reload-queue]');
  assert.ok(reloadBtn, "Conflict banner must provide a Reload latest queue button");
  await reloadBtn.trigger("click");
  await flush();

  assert.equal(getCount, 2);
  assert.equal(stage.querySelector('[data-conflict-banner="true"]'), null, "Reload must clear conflict banner");
  assert.ok(stage.innerHTML.includes("PROP-0002"), "Reload must show refreshed proposal");
  assert.ok(stage.innerHTML.includes(SAMPLE_DIGEST_V2), "Reload must show refreshed digest");
  assert.ok(stage.innerHTML.includes('data-request-version="3"'), "Reload must show updated version");
  cleanup();
});

test("RBAC HTTP 403 and Integrity HTTP 422 render clear fail-closed error banners", async () => {
  // 1) Initial load 403 for agent role
  const stage403 = makeStage();
  const cleanup1 = await renderRevisions(
    stage403,
    {
      role: "agent",
      api: {
        async engineeringRevisions() {
          throw new ApiError(
            "Agent role cannot access operator revision endpoints; use the local bomcad-revisions CLI.",
            { status: 403, endpoint: "/api/engineering/revisions", role: "agent", isUnauthorized: true },
          );
        },
      },
    },
    () => false,
    { id: "PM-0003" },
  );
  assert.ok(stage403.querySelector('[data-rbac-banner="true"]'), "RBAC 403 banner must render on initial load");
  assert.ok(stage403.innerHTML.includes("HTTP 403"));
  assert.ok(stage403.innerHTML.includes("Agent role cannot access operator revision endpoints"));
  assert.ok(stage403.innerHTML.includes("Active role: agent"));
  cleanup1();

  // 2) Mutation 403 preserves queue and renders RBAC banner
  const stageMut403 = makeStage();
  const cleanup2 = await renderRevisions(
    stageMut403,
    {
      role: "buyer",
      toast() {},
      api: {
        async engineeringRevisions() {
          return makeQueuePayload([makeProposedRequest()]);
        },
        async postEngineeringRevision() {
          throw new ApiError(
            "Engineering revisions require an engineer or admin role.",
            { status: 403, endpoint: "/api/engineering/revisions", role: "buyer", isUnauthorized: true },
          );
        },
      },
    },
    () => false,
    { id: "PM-0003" },
  );
  await stageMut403.querySelector('[data-rev-action="withdraw"]').trigger("click");
  await stageMut403.querySelector('[data-panel-form="withdraw"]').trigger("submit");
  await flush();
  assert.ok(stageMut403.querySelector('[data-rbac-banner="true"]'), "Mutation 403 must render RBAC banner");
  assert.ok(stageMut403.innerHTML.includes("REV-0001"), "Queue must remain visible after 403 mutation refusal");
  cleanup2();

  // 3) Integrity 422 on tampered proposal
  const stage422 = makeStage();
  const cleanup3 = await renderRevisions(
    stage422,
    {
      role: "engineer",
      api: {
        async engineeringRevisions() {
          throw new ApiError("Stored proposal 'PROP-0001' failed SHA-256 integrity verification.", {
            status: 422,
            endpoint: "/api/engineering/revisions",
            role: "engineer",
          });
        },
      },
    },
    () => false,
    { id: "PM-0003" },
  );
  assert.ok(stage422.querySelector('[data-integrity-banner="true"]'), "HTTP 422 must render integrity banner");
  assert.ok(stage422.innerHTML.includes("failed SHA-256 integrity verification"));
  cleanup3();
});

test("XSS payloads in every user/agent/server field are strictly HTML-escaped", async () => {
  const xss = `<script>window.__xss=1</script><img src=x onerror="alert(1)">`;
  const evilProposal = makePumpBracketProposal({
    agent_name: `agent ${xss}`,
    summary: `summary ${xss}`,
    rationale: `rationale ${xss}`,
    affected_files: [`cad/${xss}.stl`],
    fit: {
      status: "pass",
      summary: `fit ${xss}`,
      min_clearance_mm: 0.2,
      target_range_mm: `range ${xss}`,
      interference_mm3: 0,
      pairs: [{ a: `pump${xss}`, b: `bracket${xss}`, gap_mm: 0.2, state: "fits" }],
    },
    slice: {
      status: "current",
      summary: `slice ${xss}`,
      printer: `printer ${xss}`,
      material: `material ${xss}`,
      slicer_version: `v${xss}`,
      layers: 150,
      print_time_minutes: 30,
      filament_grams: 10,
      slice_fresh: true,
    },
    cost: {
      status: "within_budget",
      summary: `cost ${xss}`,
      currency: "USD",
      current_unit_cost: 10,
      proposed_unit_cost: 11,
      delta_unit_cost: 1,
      notes: `notes ${xss}`,
    },
  });
  const evilReq = makeProposedRequest({
    part_name: `Bracket ${xss}`,
    prompt: `prompt ${xss}`,
    constraints: `constraints ${xss}`,
    requested_by: `user ${xss}`,
    latest_proposal: evilProposal,
    proposals: [evilProposal],
  });
  const payload = {
    ...makeQueuePayload([evilReq], { id: "PM-0003", name: `Bracket ${xss}`, kind: "made" }),
    project: `Pump mount ${xss}`,
    disclaimer: `Local only ${xss}`,
  };

  const stage = makeStage();
  const cleanup = await renderRevisions(
    stage,
    {
      role: "engineer",
      api: { async engineeringRevisions() { return payload; } },
    },
    () => false,
    { id: "PM-0003" },
  );
  const html = stage.innerHTML;
  assert.ok(!html.includes("<script>"), "Raw <script> tag must never appear in rendered HTML");
  assert.ok(!html.includes("<img "), "Raw <img> tag must never appear in rendered HTML");
  assert.ok(html.includes("&lt;script&gt;window.__xss=1&lt;/script&gt;"), "Escaped text should still be rendered");
  cleanup();
});

test("Stale-render guard and cleanup abort suppress all late DOM mutations", async () => {
  // 1) Already stale before start
  const stage1 = makeStage();
  stage1.innerHTML = "<div id='sentinel'>untouched</div>";
  let called = false;
  await renderRevisions(
    stage1,
    { api: { async engineeringRevisions() { called = true; return makeQueuePayload([]); } } },
    () => true,
    { id: "PM-0003" },
  );
  assert.equal(called, false, "Stale entry must not call API");
  assert.equal(stage1.innerHTML, "<div id='sentinel'>untouched</div>");

  // 2) Becomes stale while GET is in flight
  const stage2 = makeStage();
  let staleFlag = false;
  let resolveFetch;
  let observedSignal = null;
  const pending = renderRevisions(
    stage2,
    {
      api: {
        engineeringRevisions(_part, opts) {
          observedSignal = opts?.signal || null;
          return new Promise((resolve) => {
            resolveFetch = resolve;
          });
        },
      },
    },
    () => staleFlag,
    { id: "PM-0003" },
  );
  assert.ok(stage2.innerHTML.includes("Loading revision requests"), "Loading state shown while pending");
  staleFlag = true;
  resolveFetch(makeQueuePayload([makeProposedRequest()]));
  const cleanup2 = await pending;
  assert.ok(!stage2.innerHTML.includes("REV-0001"), "Stale response must not overwrite stage");
  assert.ok(observedSignal && observedSignal.aborted === false);
  cleanup2();
  assert.equal(observedSignal.aborted, true, "Cleanup must abort active AbortController");
});

test("Unscoped project-wide mode works via get/post fallback and requires catalog part ID on new requests", async () => {
  const getCalls = [];
  const postCalls = [];
  const stage = makeStage();
  let requests = [makeProposedRequest()];

  const ctx = {
    role: "admin",
    toast() {},
    api: {
      async get(url, query) {
        getCalls.push({ url, query });
        return makeQueuePayload(requests, null);
      },
      async post(url, body) {
        assertStrictPostKeys(body);
        postCalls.push({ url, body });
        const created = {
          ...makeProposedRequest({
            id: "REV-PROJ-2",
            part_id: body.part,
            part_name: "Base plate",
            status: "pending",
            version: 1,
            prompt: body.prompt,
            constraints: body.constraints || "",
            latest_proposal: null,
            proposals: [],
          }),
        };
        requests = [created, ...requests];
        return { ...makeQueuePayload([created], { id: body.part, name: "Base plate", kind: "made" }), action: "request", request: created };
      },
    },
  };

  const cleanup = await renderRevisions(stage, ctx, () => false);
  assert.deepEqual(getCalls, [{ url: "/api/engineering/revisions", query: null }]);
  assert.ok(stage.innerHTML.includes("All project parts"));

  // Missing part ID blocked client-side
  const form = stage.querySelector("[data-new-request-form]");
  const promptEl = form.querySelector('[data-draft-field="prompt"]');
  promptEl.value = "Add chamfer to mounting holes";
  await promptEl.trigger("input");
  await form.trigger("submit");
  assert.equal(postCalls.length, 0);
  assert.ok(stage.innerHTML.includes("Enter a catalog part ID"));

  // Provide part ID -> submits and reloads project-wide queue
  const form2 = stage.querySelector("[data-new-request-form]");
  const partEl = form2.querySelector('[data-draft-field="part"]');
  partEl.value = "PM-0002";
  await partEl.trigger("input");
  await form2.trigger("submit");
  await flush();

  assert.equal(postCalls.length, 1);
  assert.equal(postCalls[0].url, "/api/engineering/revisions");
  assert.deepEqual(postCalls[0].body, {
    action: "request",
    part: "PM-0002",
    prompt: "Add chamfer to mounting holes",
  });
  assert.equal(getCalls.length, 2, "Unscoped mutation should reload full project queue");
  assert.ok(stage.innerHTML.includes("REV-PROJ-2"));
  assert.ok(stage.innerHTML.includes("REV-0001"));
  cleanup();
});

