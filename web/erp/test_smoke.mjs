#!/usr/bin/env node
// Automated verification & integrity smoke suite for BOMCAD Browser ERP Workbench (`web/erp/`).
// Run via: node web/erp/test_smoke.mjs

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ERP_ROOT = __dirname;

let passed = 0;
let failed = 0;

async function test(name, fn) {
  try {
    await fn();
    passed += 1;
    console.log(`  PASS  ${name}`);
  } catch (err) {
    failed += 1;
    console.error(`  FAIL  ${name}\n        ${err?.stack || err}`);
  }
}

function walkJsFiles(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      walkJsFiles(full, out);
    } else if (entry.name.endsWith(".js") || entry.name.endsWith(".mjs")) {
      out.push(full);
    }
  }
  return out.sort();
}

function collectExports(source) {
  const names = new Set();
  for (const m of source.matchAll(/export\s+(?:async\s+)?(?:function|class|const|let|var)\s+([A-Za-z_$][\w$]*)/g)) {
    names.add(m[1]);
  }
  for (const m of source.matchAll(/export\s*\{([^}]+)\}/g)) {
    for (const part of m[1].split(",")) {
      const cleaned = part.trim();
      if (!cleaned) continue;
      const alias = cleaned.split(/\s+as\s+/i).pop().trim();
      names.add(alias);
    }
  }
  return names;
}

function collectRelativeImports(source) {
  const imports = [];
  const re = /import\s+(?:(\*\s+as\s+[A-Za-z_$][\w$]*)|(\{[^}]+\})|([A-Za-z_$][\w$]*))\s+from\s+["'](\.[^"']+)["']/g;
  for (const m of source.matchAll(re)) {
    const namedBlock = m[2];
    const spec = m[4];
    const names = [];
    if (namedBlock) {
      for (const part of namedBlock.slice(1, -1).split(",")) {
        const cleaned = part.trim();
        if (!cleaned) continue;
        const orig = cleaned.split(/\s+as\s+/i)[0].trim();
        names.push(orig);
      }
    }
    imports.push({ spec, names });
  }
  return imports;
}

console.log("BOMCAD web/erp/ Smoke & Integrity Verification\n");

const jsFiles = walkJsFiles(ERP_ROOT);

// 1. Syntax check every JS/MJS module with `node --check`
for (const file of jsFiles) {
  const rel = path.relative(ERP_ROOT, file);
  await test(`node --check ${rel}`, () => {
    execFileSync(process.execPath, ["--check", file], { stdio: "pipe" });
  });
}

// 2. Verify every ES relative import resolves to a real file and exported symbol
await test("ES module import/export graph has zero broken imports or undefined symbols", () => {
  const sourceByPath = new Map(jsFiles.map((f) => [f, fs.readFileSync(f, "utf8")]));
  const exportsByPath = new Map(jsFiles.map((f) => [f, collectExports(sourceByPath.get(f))]));

  for (const file of jsFiles) {
    if (file.endsWith("test_smoke.mjs")) continue;
    const src = sourceByPath.get(file);
    const imports = collectRelativeImports(src);
    for (const imp of imports) {
      const target = path.resolve(path.dirname(file), imp.spec);
      assert.ok(
        fs.existsSync(target),
        `${path.relative(ERP_ROOT, file)} imports missing module '${imp.spec}' -> ${target}`,
      );
      const targetExports = exportsByPath.get(target);
      assert.ok(targetExports, `Could not inspect exports for ${target}`);
      for (const sym of imp.names) {
        assert.ok(
          targetExports.has(sym),
          `${path.relative(ERP_ROOT, file)} imports undefined symbol '${sym}' from '${imp.spec}'`,
        );
      }
    }
  }
});

// 3. Verify HTML shell structure, <bomcad-viewer> mount, RBAC role switcher, SSE ticker, and all 9 routes
await test("index.html mounts /viewer/bomcad-viewer.js, RBAC role switcher, SSE ticker, and all 9 routes", () => {
  const html = fs.readFileSync(path.join(ERP_ROOT, "index.html"), "utf8");
  assert.match(html, /src="\/viewer\/bomcad-viewer\.js"/, "Missing /viewer/bomcad-viewer.js script tag");
  assert.match(html, /id="role-select"/, "Missing RBAC role switcher");
  assert.match(html, /id="entity-select"/, "Missing entity switcher");
  assert.match(html, /id="theme-toggle"/, "Missing light/dark theme toggle");
  assert.match(html, /id="sse-feed"/, "Missing live SSE event ticker");

  for (const role of ["admin", "engineer", "planner", "buyer", "accountant", "sales", "agent"]) {
    assert.match(html, new RegExp(`value="${role}"`), `Missing role option '${role}'`);
  }

  for (const route of ["overview", "configurator", "mrp", "ledger", "finance", "eto-ecm", "sap-atp", "compliance", "field"]) {
    assert.match(html, new RegExp(`data-route="${route}"`), `Missing navigation link for route '${route}'`);
  }
});

// 4. Verify CSS design tokens (light/dark, #007A76 accent, tabular-nums, balanced braces)
await test("styles.css defines light/dark tokens, #007A76 accent, tabular-nums, and balanced braces", () => {
  const css = fs.readFileSync(path.join(ERP_ROOT, "styles.css"), "utf8");
  assert.match(css, /#007a76/i, "Missing #007A76 active accent token");
  assert.match(css, /\[data-theme="dark"\]/, "Missing dark theme token block");
  assert.match(css, /font-variant-numeric:\s*tabular-nums/, "Missing tabular-nums monospace rule");
  const opens = (css.match(/\{/g) || []).length;
  const closes = (css.match(/\}/g) || []).length;
  assert.equal(opens, closes, `Unbalanced CSS braces: ${opens} '{' vs ${closes} '}'`);
});

// 5. Verify full SERVER-API-CONTRACT endpoint coverage across web/erp/
await test("All required SERVER-API-CONTRACT endpoints are wired to live fetch/SSE calls", () => {
  const apiSrc = fs.readFileSync(path.join(ERP_ROOT, "lib/api.js"), "utf8");
  const requiredEndpoints = [
    "/api/health",
    "/api/overview",
    "/api/stream",
    "/api/events",
    "/api/ledger/stock",
    "/api/finance/trial-balance",
    "/api/finance/statements",
    "/api/finance/consolidation",
    "/api/mrp/md04",
    "/api/mrp/what-if",
    "/api/ops/work-orders",
    "/api/procure/orders",
    "/api/procure/homesodamachine",
    "/api/configurator/families",
    "/api/configurator/configure",
    "/api/ecm/ecos",
    "/api/eto/projects",
    "/api/sales/orders",
    "/api/sales/atp",
    "/api/field/assets",
    "/api/field/pick-spare",
    "/api/sap/audit",
    "/api/compliance/artifacts",
    "/api/compliance/artifact/",
    "/api/compliance/validate",
  ];
  for (const ep of requiredEndpoints) {
    assert.ok(apiSrc.includes(ep), `Missing live API endpoint '${ep}' in lib/api.js`);
  }
  assert.ok(apiSrc.includes("X-Bomcad-Role"), "Missing X-Bomcad-Role header in lib/api.js");
  assert.ok(apiSrc.includes("X-Bomcad-Actor"), "Missing X-Bomcad-Actor header in lib/api.js");
});

// 6. Verify all 9 view modules import cleanly in Node ESM and export their render functions
const expectedViews = [
  ["views/overview.js", "renderOverview"],
  ["views/configurator.js", "renderConfigurator"],
  ["views/mrp.js", "renderMrp"],
  ["views/ledger.js", "renderLedger"],
  ["views/finance.js", "renderFinance"],
  ["views/eto_ecm.js", "renderEtoEcm"],
  ["views/sap_atp.js", "renderSapAtp"],
  ["views/compliance.js", "renderCompliance"],
  ["views/field.js", "renderField"],
];

for (const [relPath, exportName] of expectedViews) {
  await test(`ESM import ${relPath} exports ${exportName}()`, async () => {
    const mod = await import(pathToFileURL(path.join(ERP_ROOT, relPath)).href);
    assert.equal(typeof mod[exportName], "function", `Expected ${exportName} function export in ${relPath}`);
  });
}

// 7. Live unit tests on lib/format.js, lib/ui.js, and lib/api.js
await test("lib/format.js formats Money, Decimal, mm, mm3, enums, buckets, and escapes/highlights XML safely", async () => {
  const fmt = await import(pathToFileURL(path.join(ERP_ROOT, "lib/format.js")).href);
  assert.equal(fmt.fmtMoney({ amount: "1234.5", currency: "USD" }), "$1,234.50 USD");
  assert.equal(fmt.fmtMoney("-42.10", "EUR"), "-€42.10 EUR");
  assert.equal(fmt.fmtQty({ value: "25", unit: "Ea" }), "25 Ea");
  assert.equal(fmt.fmtMm(12.345), "+12.35 mm");
  assert.equal(fmt.fmtMm(-53.0), "-53.00 mm");
  assert.equal(fmt.fmtMm3(1842.6), "1,842.6 mm³");
  assert.equal(fmt.fmtPct("34.56"), "34.6%");
  assert.equal(fmt.stockBucketLabel({ kind: "project_q_stock", wbs_id: "WBS-CRANE-01" }), "Q-Stock (WBS-CRANE-01)");
  assert.equal(fmt.resolveMeshUrl("cad/reel.mesh"), "/cad/reel.mesh");
  assert.equal(fmt.resolveMeshUrl("/cad/reel.mesh"), "/cad/reel.mesh");
  assert.equal(fmt.unwrapCharValue({ kind: "int", value: 600 }), 600);

  const highlighted = fmt.highlightArtifact(`<Invoice id="1"><Note><script>alert(1)</script></Note></Invoice>`, "application/xml");
  assert.ok(!highlighted.includes("<script>"), "XML highlighter must escape raw HTML tags");
  assert.ok(highlighted.includes("xml-tag"), "XML highlighter should style XML tags");
});

await test("lib/ui.js renders KPI cards, RBAC error banners, and <bomcad-viewer> host cleanly", async () => {
  const ui = await import(pathToFileURL(path.join(ERP_ROOT, "lib/ui.js")).href);
  const card = ui.kpiCard({ label: "Net Income", value: "$10.00 USD", tone: "pass" });
  assert.ok(card.includes("kpi-card tone-pass") && card.includes("$10.00 USD"));

  const viewer = ui.viewerHostHtml({ id: "v1", src: "scene.mesh", mode: "pick", theme: "dark" });
  assert.ok(viewer.includes("<bomcad-viewer") && viewer.includes('src="/cad/scene.mesh"') && viewer.includes('mode="pick"'));

  const rbacErr = ui.errorBanner({ status: 403, role: "agent", isUnauthorized: true, message: "missing PostJournal" });
  assert.ok(rbacErr.includes("RBAC Authorization Denied") && rbacErr.includes("agent"));
});

await test("lib/api.js builds X-Bomcad-Role headers, unwraps {ok:true,data}, and flags 403 RBAC denials", async () => {
  const { BomcadApiClient, ApiError } = await import(pathToFileURL(path.join(ERP_ROOT, "lib/api.js")).href);
  let activeRole = "engineer";
  const client = new BomcadApiClient({ baseUrl: "http://127.0.0.1:8080", getRole: () => activeRole });

  assert.equal(client.headers()["X-Bomcad-Role"], "engineer");
  assert.equal(client.headers()["X-Bomcad-Actor"], "workbench-engineer");
  assert.equal(client.buildUrl("/api/events", { company: "US01", limit: 20, empty: "" }), "http://127.0.0.1:8080/api/events?company=US01&limit=20");

  // Exercise live envelope parsing via temporary fetch stub in unit test
  const origFetch = globalThis.fetch;
  try {
    globalThis.fetch = async (_url, opts) => {
      assert.equal(opts.headers["X-Bomcad-Role"], "agent");
      return {
        ok: false,
        status: 403,
        headers: new Headers({ "content-type": "application/json" }),
        json: async () => ({ ok: false, error: "unauthorized: actor workbench-agent lacks permission admin" }),
      };
    };
    activeRole = "agent";
    await assert.rejects(
      () => client.post("/api/migrate/graduate", {}),
      (err) => err instanceof ApiError && err.isUnauthorized === true && err.status === 403,
    );

    globalThis.fetch = async () => ({
      ok: true,
      status: 200,
      headers: new Headers({ "content-type": "application/json" }),
      json: async () => ({ ok: true, data: { status: "ok", event_count: 42 } }),
    });
    const health = await client.health();
    assert.equal(health.event_count, 42);
  } finally {
    globalThis.fetch = origFetch;
  }
});

// 8. Verify 3D views reference <bomcad-viewer> properly (CPQ, ECO Before/After, Field Digital Twin)
await test("CPQ, ECO Blast Radius, and Field Digital Twin all embed live <bomcad-viewer>", () => {
  for (const rel of ["views/configurator.js", "views/eto_ecm.js", "views/field.js"]) {
    const src = fs.readFileSync(path.join(ERP_ROOT, rel), "utf8");
    assert.ok(src.includes("viewerHostHtml"), `${rel} must embed <bomcad-viewer> via viewerHostHtml`);
    assert.ok(src.includes("bindViewerTelemetry"), `${rel} must wire viewer telemetry`);
  }
  const fieldSrc = fs.readFileSync(path.join(ERP_ROOT, "views/field.js"), "utf8");
  assert.ok(fieldSrc.includes('mode: "pick"'), "views/field.js must enable pick mode on <bomcad-viewer>");
  assert.ok(fieldSrc.includes("onPick"), "views/field.js must listen for <bomcad-viewer> pick events");
});

// 9. Execute all 9 view renderers in Node against exact `crates/server/src/routes.rs` shapes to prove zero runtime ReferenceErrors/TypeErrors
function makeStageStub() {
  let html = "";
  const children = new Map();
  const makeChild = (id) => ({
    id,
    innerHTML: "",
    textContent: "",
    disabled: false,
    classList: { add() {}, remove() {}, toggle() {} },
    setAttribute() {},
    getAttribute() { return ""; },
    addEventListener() {},
    querySelector() { return null; },
    querySelectorAll() { return []; },
  });
  return {
    get innerHTML() { return html; },
    set innerHTML(v) { html = String(v); },
    get allRenderedHtml() {
      return [html, ...[...children.values()].map((c) => c.innerHTML)].join("\n");
    },
    querySelector(sel) {
      if (sel && sel.startsWith("#")) {
        if (!children.has(sel)) children.set(sel, makeChild(sel.slice(1)));
        return children.get(sel);
      }
      return null;
    },
    querySelectorAll() { return []; },
  };
}

function makeCtxStub(mockApi) {
  return {
    api: mockApi,
    role: "admin",
    entity: "",
    theme: "light",
    health: { status: "ok", event_count: 100, version: "0.1.0", workspace_name: "Test" },
    companies: [
      { code: "US01", legal_name: "VoltTrack US Inc.", functional_currency: "USD", erp_origin: "sap_s4_hana" },
      { code: "DE01", legal_name: "VoltTrack GmbH", functional_currency: "EUR", erp_origin: "sap_s4_hana" },
      { code: "MX01", legal_name: "VoltTrack Monterrey SA", functional_currency: "MXN", erp_origin: "sap_business_one" },
    ],
    liveEvents: [],
    navigate() {},
    toast() {},
    openDrawer() {},
    openCodeDrawer() {},
    refreshHealth() {},
    setCompanies() {},
    reload() {},
  };
}

// Provide minimal `window` shim for overview's SSE listener registration during Node smoke execution
if (typeof globalThis.window === "undefined") {
  globalThis.window = {
    addEventListener() {},
    removeEventListener() {},
  };
}

const serverShapedApi = {
  overview: async () => ({
    workspace_name: "VoltTrack Motion Systems",
    fiscal_year: 2026,
    total_events: 150,
    companies: [
      { code: "US01", legal_name: "VoltTrack US", country_iso2: "US", functional_currency: "USD", tax_id: "47-1234567", erp_origin: "sap_s4_hana" },
      { code: "MX01", legal_name: "VoltTrack MX", country_iso2: "MX", functional_currency: "MXN", tax_id: "VTM200101ABC", erp_origin: "sap_business_one" },
    ],
    plants: [
      { id: "US-01", company: "US01", name: "Omaha Plant", city: "Omaha", country_iso2: "US" },
      { id: "MX-01", company: "MX01", name: "Monterrey Plant", city: "Monterrey", country_iso2: "MX" },
    ],
    stock_valuation: [
      { company: "US01", total_stock_value: "12000.00", total_wip_value: "0.00", total_inventory_value: "12000.00", gl_inventory_total: "12000.00", variance: "0.00", is_reconciled: true, active_positions: 4 },
    ],
    all_stock_reconciled: true,
    consolidation: { reporting_currency: "USD", total_revenue: "500000.00", net_income: "85000.00", eliminations_count: 3, is_balanced: true },
    mrp: { planning_date: "2026-06-15", planned_orders_count: 8, open_exceptions_count: 2, shortage_count: 1, total_planned_spend: "14200.00" },
    eto_projects_count: 1,
    ecos_count: 1,
    sap_anomalies_count: 6,
    compliance: { passed: 4, total: 4, pass_rate_pct: 100.0 },
    homesodamachine: { available: true, path: "/hsm", is_clean: true, parts_total: 100, purchase_spend: { amount: "1234.56", currency: "USD" }, events_ingested: 200 },
  }),
  events: async () => ({
    count: 1,
    latest_seq: 1,
    events: [{ seq: 1, occurred_at: "2026-06-15T12:00:00Z", company: "US01", plant: "US-01", aggregate_type: "stock", aggregate_id: "STK-1", event_type: "stock.received", actor_id: "admin" }],
  }),
  configuratorFamilies: async () => ([
    {
      family_id: "VT-MCR",
      name: "VoltTrack Motorized Cable Reel",
      description: "Configurable cable reel",
      revision: "A",
      plant: "US-01",
      currency: "USD",
      base_price: "3400",
      characteristics: [
        { name: "drum_diameter_mm", label: "Drum Dia", unit: "mm", characteristic: { type: "int_range", domain: { min: 400, max: 800, step: 200 } }, required: true },
        { name: "motor_frame", label: "Motor Frame", characteristic: { type: "enum", domain: ["IEC80", "IEC100", "IEC132"] }, required: true },
      ],
    },
  ]),
  configuratorConfigure: async () => ({
    status: "verified",
    family_id: "VT-MCR",
    quote_id: "11111111-1111-1111-1111-111111111111",
    mesh_url: "/cad/cpq-test.mesh",
    fit_results: [{ spec_id: "VT-FIT-1", name: "Motor to Base", side_a: ["drive_motor"], side_b: ["frame_base"], passed: true, fit_state: "Clear", gap_mm: 18.5, interference_mm3: 0, target_min_gap_mm: 5.0 }],
    bom: { lines: [{ item_no: 10, part_id: "VT-FRAME", description: "Frame", category: "Structural", qty: { value: "1", unit: "Ea" }, unit_cost: { amount: "285", currency: "USD" }, extended_cost: { amount: "285", currency: "USD" }, lead_time_days: 5, solid_name: "frame_base" }] },
    routing: { operations: [{ seq: 10, work_center_id: "WC-ASM-01", description: "Assemble", setup_minutes: "30", run_minutes_per_unit: "60", queue_minutes: "15" }] },
    pricing: { currency: "USD", base_price: { amount: "3400", currency: "USD" }, list_price: { amount: "4500", currency: "USD" }, material_cost: { amount: "1800", currency: "USD" }, conversion_cost: { amount: "600", currency: "USD" }, total_cost: { amount: "2400", currency: "USD" }, gross_margin: { amount: "2100", currency: "USD" }, margin_percent: "46.7" },
    unit_cost: { amount: "2400", currency: "USD" },
    selling_price: { amount: "4500", currency: "USD" },
    margin_pct: "46.7",
    lead_days: 14,
    violations: [],
  }),
  mrpMd04: async () => ({
    planning_date: "2026-06-15",
    md04: { "VT-REEL": { part_id: "VT-REEL", plant: "US-01", llc: 0, safety_stock: "2", rows: [{ date: "2026-06-15", kind: "stock", reference_id: "ONHAND", change_qty: "5", available_qty: "5", exception_kinds: [] }] } },
    planned_orders: [{ id: "PLO-1", part_id: "VT-REEL", plant: "US-01", kind: "make", llc: 0, start_date: "2026-06-15", due_date: "2026-06-25", qty: "3", estimated_cost: "6000" }],
    pegging_links: [{ planned_order_id: "PLO-1", part_id: "VT-REEL", root_demand_id: "SO-1", root_source: "sales_order", root_part_id: "VT-REEL", root_due_date: "2026-06-25", level: 0, pegged_qty: "3" }],
    exceptions: [{ part_id: "VT-REEL", kind: "expedite", reference_id: "PO-1", date: "2026-06-20", recommended_date: "2026-06-18", qty: "3", message: "Expedite receipt" }],
    total_planned_spend: "6000",
    work_center_loads: { "WC-CNC-01": { work_center_id: "WC-CNC-01", daily_buckets: [], peak_finite_load_pct: "88.0", peak_unconstrained_load_pct: "92.0", avg_finite_utilization_pct: "64.0", overloaded_days: 0 } },
    aps: { exceptions: [] },
  }),
  stockLedger: async () => ({
    all_reconciled: true,
    companies: [
      {
        company: "US01",
        positions: [{ key: { company: "US01", plant: "US-01", storage_location: "RAW", part_id: "VT-MOTOR", bucket: { kind: "unrestricted" } }, base_unit: "Ea", currency: "USD", valuation_method: { method: "fifo" }, on_hand: "10", reserved: "2", layers: [{ layer_id: "L1", received_at: "2026-01-10T00:00:00Z", remaining_qty: "10", unit_cost: "150", remaining_value: "1500" }] }],
        reconciliation: { company: "US01", subledger_stock_value: "1500", subledger_wip_value: "0", subledger_total_value: "1500", gl_raw_1300: "1500", gl_wip_1310: "0", gl_fg_1320: "0", gl_q_stock_1330: "0", gl_inventory_total: "1500", difference: "0", is_reconciled: true },
      },
    ],
  }),
  purchaseOrders: async () => ({
    purchase_orders: [{ id: "PO-100", company: "US01", plant: "US-01", vendor_id: "V-1", currency: "USD", status: "approved", lines: [{ line_no: 1, part_id: "VT-MOTOR", ordered_qty: "10", received_qty: "10", invoiced_qty: "10", unit_price: "150" }] }],
  }),
  homesodamachine: async () => ({
    available: true,
    is_clean: true,
    hsm_root: "/hsm",
    parts_total: 100,
    parts_by_kind: { hardware: 50 },
    bom_assemblies: 12,
    bom_edges: 90,
    bom_max_depth: 4,
    bom_is_acyclic: true,
    orders_total: 40,
    purchase_spend_computed: { amount: "5000.00", currency: "USD" },
    purchase_spend_summary_declared: { amount: "5000.00", currency: "USD" },
    purchase_spend_delta: { amount: "0.00", currency: "USD" },
    spend_by_purpose: { prototype: { amount: "5000.00", currency: "USD" } },
    stock_resources_total: 80,
    stock_events_total: 120,
    labor_sections: 5,
    labor_operations: 30,
    labor_total_minutes: "420",
    machine_time_operations: 15,
    machine_time_row_sum_minutes: "310",
    machine_time_declared_minutes: "310",
    fitted_checks_total: 12,
    fitted_unique_materials: 8,
    events_ingested: 250,
    discrepancies: [],
  }),
  consolidation: async () => ({
    reporting_currency: "USD",
    from: "2026-01-01",
    to: "2026-12-31",
    entities: [{ company: "US01", functional_currency: "USD", average_fx_rate: "1", closing_fx_rate: "1", translated_net_income: "50000", translated_assets: "200000", translated_liabilities: "50000", cta_adjustment: "0" }],
    eliminations: [{ category: "revenue_cogs", creditor_or_seller: "US01", debtor_or_buyer: "MX01", eliminated_amount: "15000" }],
    unmatched_intercompany: [],
    income_statement: { reporting_currency: "USD", from: "2026-01-01", to: "2026-12-31", intercompany_revenue_eliminated: "15000", intercompany_cogs_eliminated: "15000", statement: { total_revenue: "250000", net_income: "50000", gross_margin_pct: "40.0" } },
    balance_sheet: { reporting_currency: "USD", as_of: "2026-12-31", assets: { "1100": "100000" }, total_assets: "200000", liabilities: { "2100": "50000" }, total_liabilities: "50000", equity_accounts: { "3000": "100000" }, current_period_net_income: "50000", cta_total: "0", total_equity: "150000", intercompany_arap_eliminated: "10000", balance_difference: "0", is_balanced: true },
  }),
  trialBalance: async () => ({ company: "US01", as_of: "2026-12-31", functional_currency: "USD", lines: [], total_debits: "1000", total_credits: "1000", total_net_debits: "1000", total_net_credits: "1000", is_balanced: true }),
  statements: async () => ({ income_statement: { total_revenue: "1000", net_income: "200" }, balance_sheet: { total_assets: "1000", total_liabilities: "400", total_equity: "600", is_balanced: true }, cash_flow: { gl_ending_cash: "500", reconciles_to_gl: true } }),
  etoProjects: async () => ({
    projects: [{
      project: {
        id: "PRJ-CRANE-01", root_wbs: "WBS-01", name: "Port Crane Electrification", company: "DE01", plant: "DE-01", customer_id: "CUST-HAMBURG", currency: "EUR", contract_value: "480000", status: "active", planned_start: "2026-01-01", planned_finish: "2026-09-30",
        elements: { "WBS-01": { id: "WBS-01", code: "1.0", name: "Engineering", phase: "engineering", status: "in_progress", planned_start: "2026-01-01", planned_finish: "2026-03-31", planned_budget: "100000", committed_po_cost: "40000", actual_cost: "35000", percent_complete: "65" } },
        progressive_bom: { lines: [{ line_no: 1, part_id: "VT-WINDING", description: "Copper Winding", wbs_id: "WBS-01", qty: { value: "2", unit: "Ea" }, maturity: "provisional_long_lead", released_po_id: "PO-9", released_qty: "2", received_q_stock_qty: "2" }] },
        milestones: [],
      },
      earned_value: { currency: "EUR", planned_budget: "360000", planned_value: "200000", earned_value: "210000", actual_cost: "195000", committed_po_cost: "40000", percent_complete: "58.3", cpi: "1.077", spi: "1.050", eac: "334261", vac: "25739", forecast_margin: "145739", forecast_margin_pct: "30.4" },
    }],
  }),
  ecos: async () => ({
    items: [{
      eco: { id: "ECO-2026-01", part_id: "VT-BRKT", from_rev: "A", to_rev: "B", title: "Gusset Reinforcement", description: "Added rib", reason: "safety", interchangeability: { kind: "non_interchangeable" }, status: "approved", currency: "USD" },
      blast_report: {
        geometry: { shape_changed: true, added_mm3: 1200.5, removed_mm3: 150.0, moved_mm: 4.5, surface_moved_mm: 4.5, changed_solids: ["mounting_bracket"], moved_solids: [], added_solids: [], removed_solids: [], summary_text: "Changed 1 solid" },
        financial_impact: { currency: "USD", scrap_writeoff: "900", rework_cost: "200", po_exposure: "1500", po_amendment_cost_delta: "120", unit_cost_delta: "15", total_transition_cost: "1220", total_financial_exposure: "2600" },
        bom_diff: { bom_cost_delta: "15", diffs: [] },
        affected_stock: [],
        affected_po_lines: [],
        affected_work_orders: [],
      },
      before_mesh_url: "/cad/eco-before.mesh",
      after_mesh_url: "/cad/eco-after.mesh",
    }],
  }),
  sapAudit: async () => ({
    anomalies_count: 1,
    rescue_plans_count: 1,
    s4_extract_files: ["MARA.csv"],
    b1_extract_files: ["OITM.csv"],
    report: {
      graph: {
        snapshot_id: "SNAP-1",
        as_of_date: "2026-06-15",
        entities: { US01: { company_code: "US01", origin: "sap_s4_hana", functional_currency: "USD", plants: ["US-01"] }, MX01: { company_code: "MX01", origin: "sap_business_one", functional_currency: "MXN", plants: ["MX-01"] } },
        parts: { "VT-SR-08": {} },
        intercompany_links: [],
        federation_stats: { parts_federated: 20, stock_events_appended: 10, journal_entries_posted: 12, journal_entries_quarantined: 0 },
      },
      anomalies: [{ code: "ATP-001", severity: "critical", category: "blind_regional_atp_gap", entities: ["MX01", "US01"], record_id: "ORDR-42", description: "MX-01 stockout while US-01 holds stock", remediation: "Execute STO" }],
      rescue_plans: [{ b1_plant: "MX-01", b1_doc_num: "ORDR-42", canonical_part_id: "VT-SR-08", b1_item_code: "MX-SR08", demanded_qty: "5", local_available_qty: "0", rescued_qty: "5", unit: "Ea", legs: [{ from_plant: "US-01", to_plant: "MX-01", transfer_qty: "5", estimated_lead_days: 3 }] }],
      summary: { total_anomalies: 1, critical_count: 1, error_count: 0, warning_count: 0, by_category: { blind_regional_atp_gap: 1 }, rescue_plan_count: 1, total_rescued_qty: "5" },
    },
  }),
  complianceArtifacts: async () => ({
    passed: 1,
    total: 1,
    artifacts: [{ id: "mx-cfdi-1", jurisdiction: "MX", format: "CFDI 4.0", filename: "mx-cfdi-1.xml", company: "MX01", invoice_id: "INV-MX-1", fiscal_uuid: "550e8400-e29b-41d4-a716-446655440000", valid: true, validator: "xmllint + OpenSSL", errors: [], warnings: [] }],
  }),
  complianceArtifactXml: async () => ({ content: `<cfdi:Comprobante Version="4.0"/>`, contentType: "application/xml" }),
  fieldAssets: async () => ({
    assets: [{
      mesh_url: "/cad/vt-mcr-2014.mesh",
      asset: {
        asset_id: "AST-1", serial_no: "VT-MCR-2014-0042", part_id: "VT-MCR-600", revision: "A", description: "2014 Cable Reel", company: "US01", plant: "US-01", customer_id: "CUST-1", site_location: { site_name: "Port of Long Beach", city: "Long Beach", country_iso2: "US" }, ship_date: "2014-05-12", warranty_end: "2016-05-12", status: "in_service", git_commit: "abcdef123456", assembly_3d_path: "cad/vt-mcr-2014.mesh",
        as_built_bom: [{ node_id: "reel/brush", solid_names: ["slip_ring_housing"], part_id: "VT-BRUSH-V1", revision: "A", description: "Slip Ring Brush", qty: { value: "1", unit: "Ea" }, is_wear_part: true, children: [] }],
        certificates: [],
        service_history: [],
      },
    }],
  }),
  fieldPickSpare: async () => ({
    picked_input: "slip_ring_housing",
    as_built_part: "VT-BRUSH-V1",
    resolved_part: "VT-BRUSH-V4",
    matched_component: { revision: "A" },
    supersession_chain: [
      { old_part: "VT-BRUSH-V1", new_part: "VT-BRUSH-V2", eco_id: "ECO-2017-01", effective_date: "2017-03-01", interchangeability: { kind: "drop_in" } },
      { old_part: "VT-BRUSH-V2", new_part: "VT-BRUSH-V3", eco_id: "ECO-2020-04", effective_date: "2020-06-01", interchangeability: { kind: "adapter_kit_required", kit_part: "VT-KIT-ADAPT-01" } },
      { old_part: "VT-BRUSH-V3", new_part: "VT-BRUSH-V4", eco_id: "ECO-2024-09", effective_date: "2024-02-01", interchangeability: { kind: "drop_in" } },
    ],
    required_adapter_kits: [{ original_kit_part: "VT-KIT-ADAPT-01", resolved_kit_part: "VT-KIT-ADAPT-01", triggered_by_eco: "ECO-2020-04", from_part: "VT-BRUSH-V2", to_part: "VT-BRUSH-V3", notes: "Mounting collar retrofit" }],
    compatibility_summary: "3-hop supersession with adapter kit",
    requires_engineering_review: false,
    asset_age_days: 4410,
    under_warranty: false,
    quote: { quote_id: "SPQ-1", currency: "USD", revenue_account: "4200", max_lead_days: 5, subtotal: { amount: "640.00", currency: "USD" }, lines: [{ line_no: 1, part_id: "VT-BRUSH-V4", description: "Brush Gen4", role: "replacement_part", quantity: "1", unit: "Ea", unit_price: { amount: "490", currency: "USD" }, extended_price: { amount: "490", currency: "USD" }, lead_days: 5 }] },
  }),
};

for (const [relPath, exportName] of expectedViews) {
  await test(`Live render execution: ${exportName}() renders server-shaped payload cleanly`, async () => {
    const mod = await import(pathToFileURL(path.join(ERP_ROOT, relPath)).href);
    const stage = makeStageStub();
    const ctx = makeCtxStub(serverShapedApi);
    const cleanup = await mod[exportName](stage, ctx, () => false);
    const combined = stage.allRenderedHtml;
    assert.ok(combined.length > 200, `${exportName} rendered unexpectedly short output`);
    assert.ok(!combined.includes("undefined"), `${exportName} leaked literal 'undefined' into rendered HTML`);
    assert.ok(!combined.includes("NaN"), `${exportName} leaked literal 'NaN' into rendered HTML`);
    if (typeof cleanup === "function") cleanup();
  });
}

console.log(`\nSummary: ${passed} passed, ${failed} failed.`);
if (failed > 0) process.exit(1);
