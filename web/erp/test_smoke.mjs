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

// 3. Verify HTML shell structure, <bomcad-viewer> mount, RBAC role switcher, SSE ticker, and all 12 routes
await test("index.html mounts /viewer/bomcad-viewer.js, RBAC role switcher, SSE ticker, and all 12 routes", () => {
  const html = fs.readFileSync(path.join(ERP_ROOT, "index.html"), "utf8");
  assert.match(html, /src="\/viewer\/bomcad-viewer\.js"/, "Missing /viewer/bomcad-viewer.js script tag");
  assert.match(html, /id="role-select"/, "Missing RBAC role switcher");
  assert.match(html, /id="entity-select"/, "Missing entity switcher");
  assert.match(html, /id="theme-toggle"/, "Missing light/dark theme toggle");
  assert.match(html, /id="sse-feed"/, "Missing live SSE event ticker");

  for (const role of ["admin", "engineer", "planner", "buyer", "accountant", "sales", "warehouse", "shop_floor", "quality", "agent"]) {
    assert.match(html, new RegExp(`value="${role}"`), `Missing role option '${role}'`);
  }

  for (const route of ["overview", "configurator", "mrp", "ledger", "finance", "eto-ecm", "sap-atp", "compliance", "field", "mes", "wms-pm", "copilots"]) {
    assert.match(html, new RegExp(`data-route="${route}"`), `Missing navigation link for route '${route}'`);
  }
});

// 4. Verify CSS design tokens (light/dark, #007A76 accent, tabular-nums, touch targets >= 44px, balanced braces)
await test("styles.css defines light/dark tokens, #007A76 accent, tabular-nums, 44px kiosk touch targets, and balanced braces", () => {
  const css = fs.readFileSync(path.join(ERP_ROOT, "styles.css"), "utf8");
  assert.match(css, /#007a76/i, "Missing #007A76 active accent token");
  assert.match(css, /\[data-theme="dark"\]/, "Missing dark theme token block");
  assert.match(css, /font-variant-numeric:\s*tabular-nums/, "Missing tabular-nums monospace rule");
  assert.match(css, /min-height:\s*44px/, "Missing >=44px touch-friendly kiosk target rule");
  const opens = (css.match(/\{/g) || []).length;
  const closes = (css.match(/\}/g) || []).length;
  assert.equal(opens, closes, `Unbalanced CSS braces: ${opens} '{' vs ${closes} '}'`);
});

// 5. Verify full SERVER-API-CONTRACT (§2 & §4) endpoint coverage across web/erp/
await test("All required SERVER-API-CONTRACT (§2 & §4) endpoints are wired to live fetch/SSE calls", () => {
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
    // Phase 2 endpoints (§4)
    "/api/docs/catalog",
    "/api/docs/pdf/",
    "/api/wms/overview",
    "/api/wms/putaway",
    "/api/wms/scan",
    "/api/mes/stations",
    "/api/mes/operation",
    "/api/mes/genealogy",
    "/api/mes/qa",
    "/api/maintenance/overview",
    "/api/maintenance/meter",
    "/api/maintenance/breakdown",
    "/api/wire/samples",
    "/api/wire/parse",
    "/sap/opu/odata4/bomcad",
    "/api/copilots/queue",
    "/api/copilots/run/shortage",
    "/api/copilots/run/invoice-match",
    "/api/copilots/run/sap-repair",
    "/api/copilots/proposals/",
  ];
  for (const ep of requiredEndpoints) {
    assert.ok(apiSrc.includes(ep), `Missing live API endpoint '${ep}' in lib/api.js`);
  }
  assert.ok(apiSrc.includes("X-Bomcad-Role"), "Missing X-Bomcad-Role header in lib/api.js");
  assert.ok(apiSrc.includes("X-Bomcad-Actor"), "Missing X-Bomcad-Actor header in lib/api.js");
});

// 6. Verify all 12 view modules import cleanly in Node ESM and export their render functions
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
  ["views/mes.js", "renderMes"],
  ["views/wms_pm.js", "renderWmsPm"],
  ["views/copilots.js", "renderCopilots"],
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

// 8. Verify 3D views reference <bomcad-viewer> properly (CPQ, ECO Before/After, Field Digital Twin, 3D MES Kiosk)
await test("CPQ, ECO Blast Radius, Field Digital Twin, and 3D MES Kiosk all embed live <bomcad-viewer>", () => {
  for (const rel of ["views/configurator.js", "views/eto_ecm.js", "views/field.js", "views/mes.js"]) {
    const src = fs.readFileSync(path.join(ERP_ROOT, rel), "utf8");
    assert.ok(src.includes("viewerHostHtml"), `${rel} must embed <bomcad-viewer> via viewerHostHtml`);
    assert.ok(src.includes("bindViewerTelemetry"), `${rel} must wire viewer telemetry`);
  }
  const fieldSrc = fs.readFileSync(path.join(ERP_ROOT, "views/field.js"), "utf8");
  assert.ok(fieldSrc.includes('mode: "pick"'), "views/field.js must enable pick mode on <bomcad-viewer>");
  assert.ok(fieldSrc.includes("onPick"), "views/field.js must listen for <bomcad-viewer> pick events");
});

// 9. Execute all 12 view renderers in Node against exact `crates/server` + Phase 2 shapes to prove zero runtime ReferenceErrors/TypeErrors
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
    passed: 7,
    total: 7,
    artifacts: [
      { id: "us-tax-1", jurisdiction: "US", format: "US Nexus Sales Tax JSON", filename: "us-sales-tax-return.json", company: "US01", invoice_id: "INV-US-1", valid: true, validator: "us-tax-engine", errors: [], warnings: [] },
      { id: "de-xr-1", jurisdiction: "DE", format: "XRechnung 3.0 UBL 2.1", filename: "de-xrechnung-1.xml", company: "DE01", invoice_id: "INV-DE-1", valid: true, validator: "xmllint UBL 2.1 + EN16931", errors: [], warnings: [] },
      { id: "mx-cfdi-1", jurisdiction: "MX", format: "CFDI 4.0", filename: "mx-cfdi-1.xml", company: "MX01", invoice_id: "INV-MX-1", fiscal_uuid: "550e8400-e29b-41d4-a716-446655440000", valid: true, validator: "xmllint + OpenSSL", errors: [], warnings: [] },
      { id: "fr-fx-1", jurisdiction: "FR", format: "Factur-X 1.07 CII", filename: "fr-facturx-1.xml", company: "FR01", invoice_id: "INV-FR-1", valid: true, validator: "xmllint CII D16B", errors: [], warnings: [] },
      { id: "it-fp-1", jurisdiction: "IT", format: "FatturaPA v1.2.2", filename: "it-fatturapa-1.xml", company: "IT01", invoice_id: "INV-IT-1", valid: true, validator: "xmllint SDI v1.2.2", errors: [], warnings: [] },
      { id: "br-nfe-1", jurisdiction: "BR", format: "Brazil NF-e 4.00", filename: "br-nfe-1.xml", company: "BR01", invoice_id: "NFE-BR-1", fiscal_uuid: "35260612345678000195550010000000011000000019", valid: true, validator: "xmllint SEFAZ nfe_v4.00", errors: [], warnings: [] },
      { id: "in-gst-1", jurisdiction: "IN", format: "India GST e-Invoice v1.1", filename: "in-gst-1.json", company: "IN01", invoice_id: "GST-IN-1", fiscal_uuid: "a1b2c3d4e5f60718293a4b5c6d7e8f90", valid: true, validator: "NIC v1.1 JSON Schema + RS256", errors: [], warnings: [] },
    ],
  }),
  complianceArtifactXml: async () => ({ content: `<cfdi:Comprobante Version="4.0"/>`, contentType: "application/xml" }),
  docsCatalog: async () => ({
    docs: [
      { kind: "po", filename: "po-us-001.pdf", title: "Purchase Order PO-US-001", bytes: 18420, reference_id: "PO-US-001", verified: true },
      { kind: "packing-slip", filename: "packing-slip-001.pdf", title: "Packing Slip SHP-001", bytes: 14210, reference_id: "SHP-001", verified: true },
      { kind: "commercial-invoice", filename: "commercial-invoice-001.pdf", title: "Commercial Invoice CI-001", bytes: 16500, reference_id: "CI-001", verified: true },
      { kind: "coc", filename: "coc-vt-mcr-001.pdf", title: "Certificate of Conformance", bytes: 22100, reference_id: "SN-VT-MCR-001", verified: true },
      { kind: "hybrid-facturx", filename: "hybrid-facturx-2026-001.pdf", title: "Hybrid PDF/A-3b Factur-X", bytes: 41800, reference_id: "INV-FR-001", embedded_xml_name: "factur-x.xml", verified: true },
      { kind: "traveler", filename: "traveler-wo-us-001.pdf", title: "QR Shop-Floor Traveler", bytes: 19300, reference_id: "WO-US-001", verified: true },
    ],
  }),
  docPdfUrl: (kind) => `/api/docs/pdf/${encodeURIComponent(kind)}`,
  wireSamples: async () => ({
    samples: [
      { protocol: "x12", message_type: "850", filename: "edi-850-po.edi", bytes: 540, roundtrip_verified: true, summary: "PO 850", payload: "ISA*00*          *00*          *ZZ*VOLTTRACK      *ZZ*HEARTLAND      *260615*1200*U*00401*000000001*0*P*:~" },
      { protocol: "x12", message_type: "855", filename: "edi-855-ack.edi", bytes: 420, roundtrip_verified: true, summary: "PO Ack 855", payload: "ISA*00*...~" },
      { protocol: "x12", message_type: "856", filename: "edi-856-asn.edi", bytes: 680, roundtrip_verified: true, summary: "ASN 856 SSCC-18", payload: "ISA*00*...~" },
      { protocol: "x12", message_type: "810", filename: "edi-810-inv.edi", bytes: 510, roundtrip_verified: true, summary: "Invoice 810", payload: "ISA*00*...~" },
      { protocol: "idoc", message_type: "MATMAS05", filename: "idoc-matmas05.txt", bytes: 610, roundtrip_verified: true, summary: "Material Master", payload: "EDI_DC40|MATMAS05" },
      { protocol: "idoc", message_type: "BOMMAT04", filename: "idoc-bommat04.txt", bytes: 590, roundtrip_verified: true, summary: "BOM Master", payload: "EDI_DC40|BOMMAT04" },
      { protocol: "idoc", message_type: "ORDERS05", filename: "idoc-orders05.txt", bytes: 640, roundtrip_verified: true, summary: "Sales/PO Order", payload: "EDI_DC40|ORDERS05" },
      { protocol: "idoc", message_type: "INVOIC02", filename: "idoc-invoic02.txt", bytes: 620, roundtrip_verified: true, summary: "SAP Invoice", payload: "EDI_DC40|INVOIC02" },
    ],
    odata_endpoints: [
      "/sap/opu/odata4/bomcad/$metadata",
      "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product",
      "/sap/opu/odata4/bomcad/API_BILL_OF_MATERIAL_SRV/MaterialBOM",
      "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
      "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder",
      "/sap/opu/odata4/bomcad/API_MATERIAL_DOCUMENT_SRV/A_MaterialDocumentHeader",
    ],
  }),
  wireParse: async () => ({ valid: true, message_type: "850", segments: 12 }),
  odataQuery: async (path) => ({ status: 200, ok: true, url: path, contentType: "application/json", odataVersion: "4.0", data: { "@odata.count": 1, value: [{ Product: "VT-MCR-600", Plant: "US-01", BaseUnit: "EA" }] }, rawText: "{}" }),
  mesStations: async () => ({
    stations: [
      {
        station: { station_id: "STN-US-ASSY-01", company: "US01", plant: "US-01", work_center_id: "WC-US-ASM", display_name: "Omaha Cable Reel Final Assembly", active_operator: "op-us-01", active_work_order: "WO-US-001", active_operation_seq: 20, touch_kiosk_mode: true },
        dispatch_queue: [
          {
            item: {
              work_order_id: "WO-US-001", part_id: "VT-MCR-600", revision: "A", qty: { value: "2", unit: "Ea" }, priority: "high", due_date: "2026-06-22", routing_step_seq: 20, operation_description: "Mount IEC100 Drive Motor to Reel Frame", work_center_id: "WC-US-ASM", setup_target_minutes: "15", run_target_minutes: "45", scene_mesh_path: "cad/vt-mcr-600.mesh", highlight_solids: ["drive_motor", "frame_base"], fit_overlay_targets: [], status: "in_progress",
            },
            mesh_url: "/cad/vt-mcr-600.mesh",
            clearance_overlay: {
              scene_digest: "abc1234567",
              overall_status: "amber",
              items: [
                { fit_id: "FIT-MTR-01", label: "Drive Motor ↔ Frame Base", kind: "clear", moving_solids: ["drive_motor"], mating_solids: ["frame_base"], target_min_mm: 5.0, target_max_mm: null, least_clearance_mm: 18.4, interference_mm3: 0, meeting_area_a_mm2: 0, fit_state: "fits", traffic_light: "green", amber_margin_mm: 1.0, reasons: [], summary: "Clearance 18.40 mm comfortably inside spec" },
                { fit_id: "FIT-SLIP-02", label: "Slip Ring ↔ Guard Flange", kind: "clear", moving_solids: ["slip_ring"], mating_solids: ["guard_flange"], target_min_mm: 3.0, target_max_mm: null, least_clearance_mm: 3.4, interference_mm3: 0, meeting_area_a_mm2: 0, fit_state: "tight", traffic_light: "amber", amber_margin_mm: 0.5, reasons: ["Within amber guard band"], summary: "Borderline tight clearance 3.40 mm" },
              ],
            },
          },
        ],
        executions: [
          {
            work_order_id: "WO-US-001", company: "US01", plant: "US-01", station_id: "STN-US-ASSY-01", work_center_id: "WC-US-ASM", routing_step_seq: 20, parent_serial: "SN-VT-MCR-2026-001", operator_id: "op-us-01", qty: { value: "2", unit: "Ea" }, setup_target_minutes: "15", run_target_minutes: "45", machine_ratio: "1", status: "paused", started_at: "2026-06-15T10:00:00Z", intervals: [{ started_at: "2026-06-15T10:00:00Z", ended_at: "2026-06-15T10:30:00Z", operator_id: "op-us-01" }], pauses: [], actual_setup_minutes: "10", actual_run_minutes: "20", actual_labor_minutes: "30", actual_machine_minutes: "30", labor_efficiency_pct: "105.0", good_qty: "0", scrap_qty: "0", gate: "pending",
          },
        ],
      },
      {
        station: { station_id: "STN-DE-WIND-01", company: "DE01", plant: "DE-01", work_center_id: "WC-DE-CNC", display_name: "Weil am Rhein Slip-Ring Winding", touch_kiosk_mode: true },
        dispatch_queue: [],
        executions: [],
      },
      {
        station: { station_id: "STN-MX-HARN-01", company: "MX01", plant: "MX-01", work_center_id: "WC-MX-ASM", display_name: "Monterrey Festoon Harness Cell", touch_kiosk_mode: true },
        dispatch_queue: [],
        executions: [],
      },
    ],
    executions: [],
    gates: [],
    genealogy_links: [
      { work_order_id: "WO-US-001", company: "US01", plant: "US-01", parent_serial: "SN-VT-MCR-2026-001", component_part: "VT-MOTOR-IEC100", component_revision: "A", component_description: "IEC100 Drive Motor", child_lot_or_serial: { kind: "serial", serial_no: "SN-MTR-2026-991" }, qty: { value: "1", unit: "Ea" }, solid_name: "drive_motor", bound_by: "op-us-01", bound_at: "2026-06-15T10:15:00Z" },
    ],
    frozen_as_built: [],
    clearance_overlays: [],
  }),
  mesOperation: async () => ({ status: "running" }),
  mesGenealogy: async () => ({ ok: true }),
  mesQa: async () => ({ verdict: "fail", gate: { blocked_by_ncr: "NCR-2026-042" }, ncr: { id: "NCR-2026-042", description: "Bore diameter out of tolerance" }, quarantine_intent: { sap_movement_code: "322", storage_location: "QUAR", reason: "Auto quarantine on OOT" } }),
  wmsOverview: async () => ({
    bins: [
      { bin_id: "A01-R01-L1", plant: "US-01", storage_location: "RAW", zone: "forward_pick", aisle: "A01", rack: 1, level: 1, max_weight_kg: "500", max_volume_m3: "2.0", abc_class: "A", hazmat_allowed: false, dedicated_part: "VT-MOTOR-IEC100", active: true, barcode: "BOMCAD:BIN:US-01:A01-R01-L1" },
      { bin_id: "Q01-R01-L1", plant: "US-01", storage_location: "QSTK", zone: "project_q_zone", aisle: "Q01", rack: 1, level: 1, max_weight_kg: "800", max_volume_m3: "3.0", abc_class: "B", hazmat_allowed: false, active: true, barcode: "BOMCAD:BIN:US-01:Q01-R01-L1" },
    ],
    slots: [
      { key: { bin_id: "A01-R01-L1", part_id: "VT-MOTOR-IEC100", bucket: { kind: "unrestricted" }, lot_id: "LOT-MTR-01" }, unit: "Ea", qty: "12", reserved_qty: "2", weight_kg: "240", volume_m3: "0.8", received_at: "2026-06-01T00:00:00Z" },
    ],
    occupancies: [
      { bin_id: "A01-R01-L1", used_weight_kg: "240", remaining_weight_kg: "260", used_volume_m3: "0.8", remaining_volume_m3: "1.2", total_qty: "12", active_slot_count: 1, distinct_parts: ["VT-MOTOR-IEC100"] },
    ],
    waves: [
      {
        wave_id: "WAVE-2026-001", company: "US01", plant: "US-01", status: "picking", allocation_strategy: "fifo", planning_date: "2026-06-15",
        tasks: [{ task_id: "PICK-001", wave_id: "WAVE-2026-001", sequence: 1, demand_line_id: "L1", source: { kind: "sales_order", order_id: "SO-100" }, bin_id: "A01-R01-L1", bin_barcode: "BOMCAD:BIN:US-01:A01-R01-L1", zone: "forward_pick", aisle: "A01", rack: 1, level: 1, part_id: "VT-MOTOR-IEC100", bucket: { kind: "unrestricted" }, lot_id: "LOT-MTR-01", unit: "Ea", planned_qty: "2", picked_qty: "1", estimated_weight_kg: "40", status: "partially_picked" }],
        handling_units: ["HU-0001"],
      },
    ],
    handling_units: [
      { lpn: "HU-0001", sscc18: "006141410000000018", company: "US01", plant: "US-01", kind: "pallet", status: "open", dimensions_cm: { length_cm: "120", width_cm: "100", height_cm: "80" }, tare_weight_kg: "22", max_gross_weight_kg: "600", net_weight_kg: "40", gross_weight_kg: "62", wave_ids: ["WAVE-2026-001"], items: [{ part_id: "VT-MOTOR-IEC100", qty: "2" }] },
    ],
    conservation_verified: true,
    wms_event_count: 18,
  }),
  wmsPutaway: async () => ({ recommended_bin: { bin_id: "A01-R01-L1", zone: "forward_pick", barcode: "BOMCAD:BIN:US-01:A01-R01-L1", aisle: "A01", rack: 1, level: 1, abc_class: "A" }, score: 1650, breakdown: { dedicated_part: 1000, zone_affinity: 300, abc_affinity: 200, consolidation: 150, hazmat: 0, capacity: 0, total: 1650 }, candidates: [], rejected: [] }),
  wmsScan: async () => ({ summary: "Scan committed" }),
  maintenanceOverview: async () => ({
    equipment: [
      { equipment_id: "EQ-CNC-US01", company: "US01", plant: "US-01", work_center_id: "WC-US-FAB", name: "Omaha 5-Axis CNC Mill-Turn", category: "cnc_mill", serial_no: "DMG-2024-881", manufacturer: "DMG MORI", commission_date: "2024-01-10", criticality: "critical", status: "operational", runtime_hours: "512.5", cycle_count: 4200, last_meter_date: "2026-06-15", work_center_capacity_share: "1" },
      { equipment_id: "EQ-PRINT-H2C-01", company: "US01", plant: "US-01", work_center_id: "WC-US-ASM", name: "Bambu Lab H2C Fixture Printer", category: "printer3d", serial_no: "H2C-2025-102", manufacturer: "Bambu Lab", commission_date: "2025-02-01", criticality: "standard", status: "scheduled_pm", runtime_hours: "260.0", cycle_count: 520, last_meter_date: "2026-06-15", work_center_capacity_share: "1" },
    ],
    pm_plans: [
      { plan_id: "PM-CNC-500H", equipment_id: "EQ-CNC-US01", name: "500h Spindle Calibration", order_kind: "preventive", trigger: { runtime_hours_interval: "500" }, estimated_downtime_minutes: 180, last_completed_date: "2026-01-10", last_completed_hours: "0", last_completed_cycles: 0, active: true },
    ],
    orders: [
      { order_id: "MO-PM-0001", company: "US01", plant: "US-01", equipment_id: "EQ-CNC-US01", work_center_id: "WC-US-FAB", kind: "preventive", status: "scheduled", description: "500h spindle calibration", currency: "USD", estimated_downtime_minutes: 180, scheduled_start: "2026-06-18", scheduled_end: "2026-06-18", total_maintenance_cost: "420.00" },
    ],
    due_evaluations: [],
    pm_event_count: 9,
  }),
  maintenanceMeter: async () => ({ equipment: { runtime_hours: "552.5" }, spawned_orders: [] }),
  maintenanceBreakdown: async () => ({
    planning_date: "2026-06-15",
    applied_outages: [{ order_id: "MO-BRK-0009", equipment_id: "EQ-CNC-US01", work_center_id: "WC-US-FAB", start_date: "2026-06-16", end_date: "2026-06-18" }],
    delayed_orders: [{ order_id: "WO-US-001", is_firm_work_order: true, part_id: "VT-MCR-600", requested_due_date: "2026-06-22", baseline_ctp_date: "2026-06-21", revised_ctp_date: "2026-06-24", slip_days: 3, revised_delay_days: 2, was_on_time: true, still_on_time: false, bottleneck_work_center: "WC-US-FAB", causing_maintenance_orders: ["MO-BRK-0009"] }],
    outage_exceptions: [],
    max_slip_days: 3,
    newly_late_orders: 1,
  }),
  copilotsQueue: async () => ({
    summary: { total: 3, pending_approval: 1, approved: 1, executed: 1, rejected: 0 },
    proposals: [
      {
        id: "PROP-SHORT-01", copilot_kind: "shortage_reschedule", company: "US01", plant: "US-01", title: "Approve 3D-Verified Substitute Motor VT-MOTOR-IEC100B", summary: "Replaces backordered IEC100 motor; verified clear (+14.20 mm gap, 0.0 mm³ clash) and recovers 6 delivery days.", severity: "high", required_human_roles: ["planner", "engineer", "buyer"], proposed_by_actor: "copilot-shortage", proposed_at: "2026-06-15T12:00:00Z", status: "pending_approval",
        evidence: { mrp_diff: { resolved_exceptions: 2, spend_delta: "+120.00 USD" }, disqualified_clashing_substitutes: [{ part_id: "VT-MOTOR-IEC132", gap_mm: -12.4 }] },
        action_payload: { action: "approved_substitute_swap", parent_part_id: "VT-MCR-600", original_part_id: "VT-MOTOR-IEC100", substitute_part_id: "VT-MOTOR-IEC100B", plant: "US-01", qty_per: "1", measured_min_gap_mm: 14.2, measured_interference_mm3: 0.0, cost_delta: "120.00", delivery_recovery_days: 6 },
      },
      {
        id: "PROP-INV-02", copilot_kind: "invoice_three_way_match", company: "DE01", plant: "DE-01", title: "Post Matched XRechnung Invoice INV-DE-901", summary: "UBL 2.1 XSD + EN 16931 Schematron valid; exact 3-way PO/GR/Invoice match.", severity: "info", required_human_roles: ["accountant"], proposed_by_actor: "copilot-invoice", proposed_at: "2026-06-15T12:05:00Z", status: "approved",
        evidence: { schema_proof: "xmllint UBL 2.1 + EN16931 PASS" },
        action_payload: { action: "post_ap_invoice", invoice_id: "INV-DE-901", po_id: "PO-DE-001", vendor_id: "V-DE-01", format: "xrechnung-ubl-2.1", total_invoice_amount: { amount: "4200.00", currency: "EUR" }, total_gr_ir_amount: { amount: "4200.00", currency: "EUR" }, total_ppv: { amount: "0.00", currency: "EUR" } },
        decided_by: "workbench-accountant", decided_at: "2026-06-15T12:08:00Z",
      },
      {
        id: "PROP-SAP-03", copilot_kind: "sap_dirty_data_repair", company: "MX01", plant: "MX-01", title: "Standardize Invalid SAP B1 UoM 'PCS' → 'Ea'", summary: "Repairs MD-INVALID-UOM anomaly in OITM.", severity: "warning", required_human_roles: ["planner", "admin"], proposed_by_actor: "copilot-sap-repair", proposed_at: "2026-06-15T12:10:00Z", status: "executed",
        evidence: { anomaly_code: "MD-INVALID-UOM", record_id: "OITM:MX-SR08" },
        action_payload: { action: "fix_sap_uom", target_system: "business_one", company: "MX01", table: "OITM", record_key: "MX-SR08", part_id: "VT-SR-08", field: "InvntryUom", invalid_uom: "PCS", standardized_uom: "Ea" },
        executed_by: "workbench-admin", executed_at: "2026-06-15T12:12:00Z",
      },
    ],
  }),
  copilotRunShortage: async () => ({ report: { proposals: [] }, queue_summary: { total: 3 }, events_emitted: 0 }),
  copilotRunInvoiceMatch: async () => ({ report: { approved_for_posting_proposal: true }, queue_summary: { total: 3 }, events_emitted: 0 }),
  copilotRunSapRepair: async () => ({ report: { total_anomalies_scanned: 4, actionable_proposals_enqueued: 2, proposals: [] }, queue_summary: { total: 3 }, events_emitted: 0 }),
  copilotApprove: async () => ({ ok: true }),
  copilotReject: async () => ({ ok: true }),
  copilotExecute: async () => ({ ok: true }),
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

// 10. Deep Phase 2 feature assertions across Views 7, 8, 10, 11, and 12
await test("Phase 2 MES Kiosk renders stations, <bomcad-viewer>, Green/Amber clearances, timer controls, and traveler PDF", async () => {
  const { renderMes } = await import(pathToFileURL(path.join(ERP_ROOT, "views/mes.js")).href);
  const stage = makeStageStub();
  const cleanup = await renderMes(stage, makeCtxStub(serverShapedApi), () => false);
  const html = stage.allRenderedHtml;
  for (const stn of ["STN-US-ASSY-01", "STN-DE-WIND-01", "STN-MX-HARN-01"]) {
    assert.ok(html.includes(stn), `MES Kiosk missing station '${stn}'`);
  }
  assert.ok(html.includes("<bomcad-viewer"), "MES Kiosk missing <bomcad-viewer>");
  assert.ok(html.includes("light-green") && html.includes("light-amber"), "MES Kiosk missing traffic-light clearance overlay cards");
  assert.ok(html.includes("/api/docs/pdf/traveler"), "MES Kiosk missing traveler PDF download link");
  assert.ok(html.includes('data-mes-op="start"') && html.includes('data-mes-op="complete"'), "MES Kiosk missing timer controls");
  assert.ok(html.includes("mes-genealogy-form") && html.includes("mes-qa-form"), "MES Kiosk missing genealogy or QA forms");
  if (typeof cleanup === "function") cleanup();
});

await test("Phase 2 WMS & PM renders bin heatmap, directed putaway, SSCC-18 Handling Units, and barcode scan commands", async () => {
  const { renderWmsPm } = await import(pathToFileURL(path.join(ERP_ROOT, "views/wms_pm.js")).href);
  const stage = makeStageStub();
  await renderWmsPm(stage, makeCtxStub(serverShapedApi), () => false);
  const html = stage.allRenderedHtml;
  assert.ok(html.includes("A01-R01-L1") && html.includes("wms-bin-tile"), "WMS view missing bin occupancy heatmap");
  assert.ok(html.includes("wms-putaway-form") && html.includes("wms-scan-form"), "WMS view missing putaway or scan form");
  assert.ok(html.includes("(00)006141410000000018") && html.includes("HU-0001"), "WMS view missing SSCC-18 Handling Unit");
  for (const cmd of ["ConfirmPutaway", "ConfirmPick", "CycleCountScan", "PackToHandlingUnit", "ShipHandlingUnit"]) {
    assert.ok(html.includes(cmd), `WMS barcode scanner missing command '${cmd}'`);
  }
  assert.ok(html.includes('data-wmspm-tab="pm"'), "WMS & PM view missing Plant Maintenance sub-tab");
});

await test("Phase 2 Copilots renders all 3 launch cards, evidence cards, approval controls, and Agent 403 RBAC callout", async () => {
  const { renderCopilots } = await import(pathToFileURL(path.join(ERP_ROOT, "views/copilots.js")).href);
  const stage = makeStageStub();
  const agentCtx = { ...makeCtxStub(serverShapedApi), role: "agent" };
  await renderCopilots(stage, agentCtx, () => false);
  const html = stage.allRenderedHtml;
  assert.ok(html.includes('data-launch-copilot="shortage"'), "Copilots missing Shortage launch card");
  assert.ok(html.includes('data-launch-copilot="invoiceMatch"'), "Copilots missing Invoice Match launch card");
  assert.ok(html.includes('data-launch-copilot="sapRepair"'), "Copilots missing SAP Repair launch card");
  assert.ok(html.includes("HTTP 403"), "Copilots under Agent role must display HTTP 403 RBAC refusal explanation");
  assert.ok(html.includes("+14.20 mm") && html.includes("PROP-SHORT-01"), "Copilots missing 3D clearance evidence card");
  assert.ok(html.includes('data-prop-action="approve"') && html.includes('data-prop-action="execute"'), "Copilots missing Approve/Execute buttons");
});

await test("Phase 2 Compliance renders all 7 country filter chips (US/DE/MX/FR/IT/BR/IN) and all 6 real PDF download URLs", async () => {
  const { renderCompliance } = await import(pathToFileURL(path.join(ERP_ROOT, "views/compliance.js")).href);
  const stage = makeStageStub();
  await renderCompliance(stage, makeCtxStub(serverShapedApi), () => false);
  const html = stage.allRenderedHtml;
  for (const jur of ["ALL", "US", "DE", "MX", "FR", "IT", "BR", "IN"]) {
    assert.ok(html.includes(`data-jur="${jur}"`), `Compliance view missing jurisdiction filter chip '${jur}'`);
  }
  for (const pdfKind of ["po", "packing-slip", "commercial-invoice", "coc", "hybrid-facturx", "traveler"]) {
    assert.ok(html.includes(`/api/docs/pdf/${pdfKind}`), `Compliance view missing PDF endpoint '/api/docs/pdf/${pdfKind}'`);
  }
});

await test("Phase 2 SAP Audit & ATP exposes Enterprise Wire tab (EDI X12, SAP IDoc, live S/4 OData v4)", async () => {
  const { renderSapAtp } = await import(pathToFileURL(path.join(ERP_ROOT, "views/sap_atp.js")).href);
  const stage = makeStageStub();
  await renderSapAtp(stage, makeCtxStub(serverShapedApi), () => false);
  const html = stage.allRenderedHtml;
  assert.ok(html.includes('data-sap-tab="wire"'), "SAP Audit view missing Enterprise Wire sub-tab");
  const sapSrc = fs.readFileSync(path.join(ERP_ROOT, "views/sap_atp.js"), "utf8");
  for (const marker of ["/sap/opu/odata4/bomcad/$metadata", "API_PRODUCT_SRV/A_Product", "API_BILL_OF_MATERIAL_SRV/MaterialBOM", "wireParse", "odataQuery"]) {
    assert.ok(sapSrc.includes(marker), `views/sap_atp.js missing Wire/OData integration '${marker}'`);
  }
});

// 11. Cycle 1 UX Redesign assertions
await test("Cycle 1: Sidebar numbering is cleanly 01..12 in exact visual order and 6-Persona Cockpit is wired", () => {
  const html = fs.readFileSync(path.join(ERP_ROOT, "index.html"), "utf8");
  const navIndices = [...html.matchAll(/<span class="nav-idx">(\d+)<\/span>/g)].map((m) => m[1]);
  assert.deepEqual(
    navIndices,
    ["01", "02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12"],
    `Sidebar numbering out of order: ${navIndices.join(", ")}`,
  );
  for (const persona of ["engineer", "buyer", "planner", "shop_floor", "cfo", "mx_sales"]) {
    assert.match(html, new RegExp(`data-persona="${persona}"`), `Missing Persona Cockpit button '${persona}'`);
  }
  const appSrc = fs.readFileSync(path.join(ERP_ROOT, "app.js"), "utf8");
  assert.ok(appSrc.includes("persona-focus") && appSrc.includes("activatePersona"), "app.js must wire persona focus dots and activation");
});

await test("Cycle 1: CSS defines 4-col KPI grid, 3-col PDF grid, responsive <=960px topbar, 360px workspace pill, and active pill contrast", () => {
  const css = fs.readFileSync(path.join(ERP_ROOT, "styles.css"), "utf8");
  assert.match(css, /grid-template-columns:\s*repeat\(4,\s*minmax\(0,\s*1fr\)\)/, "Missing explicit 4-col desktop .kpi-grid");
  assert.match(css, /\.pdf-grid\s*\{[\s\S]*?repeat\(3,\s*minmax\(0,\s*1fr\)\)/, "Missing symmetric 3-col .pdf-grid");
  assert.match(css, /\.workspace-pill\s*\{[\s\S]*?max-width:\s*360px/, "Missing 360px desktop .workspace-pill max-width");
  assert.match(css, /@media\s*\(max-width:\s*960px\)/, "Missing <=960px tablet topbar responsive media query");
  assert.match(css, /\.chip\.active\s+\.muted[\s\S]*?rgba\(255,\s*255,\s*255,\s*0\.86\)/, "Missing active pill .muted contrast rule");
});

await test("Cycle 1: lib/format.js fmtEnum maps SAP, Intercompany, and Copilot enums to clean human labels", async () => {
  const { fmtEnum } = await import(pathToFileURL(path.join(ERP_ROOT, "lib/format.js")).href);
  assert.equal(fmtEnum("sap_s4_hana"), "SAP S/4HANA");
  assert.equal(fmtEnum("SapS4Hana"), "SAP S/4HANA");
  assert.equal(fmtEnum("sap_business_one"), "SAP Business One");
  assert.equal(fmtEnum("SapBusinessOne"), "SAP Business One");
  assert.equal(fmtEnum("ar_ap"), "IC AR / AP");
  assert.equal(fmtEnum("ArAp"), "IC AR / AP");
  assert.equal(fmtEnum("revenue_cogs"), "IC Revenue / COGS");
  assert.equal(fmtEnum("RevenueCogs"), "IC Revenue / COGS");
  assert.equal(fmtEnum("PendingApproval"), "Pending Approval");
  assert.equal(fmtEnum("pending_approval"), "Pending Approval");
  assert.equal(fmtEnum("InvoiceThreeWayMatch"), "Invoice 3-Way Match");
  assert.equal(fmtEnum("invoice_three_way_match"), "Invoice 3-Way Match");
  assert.equal(fmtEnum("ShortageSubstitute"), "Shortage + 3D Fit");
  assert.equal(fmtEnum("SapDirtyDataRepair"), "SAP Data Repair");
});

await test("Cycle 1: Configurator ignores out-of-order stale responses and shows evaluating banner while in flight", async () => {
  const { renderConfigurator } = await import(pathToFileURL(path.join(ERP_ROOT, "views/configurator.js")).href);
  const resolvers = [];
  const listenersBySelector = new Map();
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
    addEventListener(ev, fn) {
      if (!listenersBySelector.has(`#${id}:${ev}`)) listenersBySelector.set(`#${id}:${ev}`, []);
      listenersBySelector.get(`#${id}:${ev}`).push(fn);
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  });
  const presetBtn = {
    dataset: { preset: "vt-clash-compact" },
    handlers: [],
    addEventListener(ev, fn) { if (ev === "click") this.handlers.push(fn); },
  };
  const stage = {
    get innerHTML() { return html; },
    set innerHTML(v) { html = String(v); },
    querySelector(sel) {
      if (sel && sel.startsWith("#")) {
        if (!children.has(sel)) children.set(sel, makeChild(sel.slice(1)));
        return children.get(sel);
      }
      return null;
    },
    querySelectorAll(sel) {
      if (sel === "[data-preset]") return [presetBtn];
      return [];
    },
  };
  const raceApi = {
    configuratorFamilies: serverShapedApi.configuratorFamilies,
    configuratorConfigure: (payload) => new Promise((resolve) => {
      resolvers.push({ payload, resolve });
    }),
  };

  const bootPromise = renderConfigurator(stage, makeCtxStub(raceApi), () => false);
  // Wait microtasks so initial configure request #1 is in flight
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(resolvers.length, 1, "Initial configure call should be in flight");
  assert.ok(
    children.get("#cpq-verdict-host").innerHTML.includes("Evaluating 3D fit for selected configuration"),
    "In-flight configure should show Evaluating 3D fit banner",
  );

  // Trigger preset click -> fires request #2 while #1 is still in flight
  presetBtn.handlers.forEach((fn) => fn());
  assert.equal(resolvers.length, 2, "Preset click should dispatch configure call #2");
  assert.ok(
    children.get("#cpq-verdict-host").innerHTML.includes("Evaluating 3D fit for selected configuration"),
    "New preset click should immediately show Evaluating 3D fit banner",
  );

  // Resolve request #2 FIRST (blocked_by_geometry)
  resolvers[1].resolve({
    status: "blocked_by_geometry",
    family_id: "VT-MCR",
    fit_results: [{ spec_id: "FIT-CLASH", name: "Motor Clash", passed: false, gap_mm: -12.5, interference_mm3: 4800 }],
    violations: [{ name: "Motor Clash", gap_mm: -12.5, interference_mm3: 4800 }],
  });
  await new Promise((r) => setTimeout(r, 10));
  assert.ok(
    children.get("#cpq-verdict-host").innerHTML.includes("BLOCKED BY 3D GEOMETRY"),
    "Request #2 blocked verdict should render",
  );

  // Now resolve stale request #1 LATE with status: verified — MUST BE IGNORED!
  resolvers[0].resolve({
    status: "verified",
    family_id: "VT-MCR",
    fit_results: [{ spec_id: "FIT-OK", name: "Motor Clear", passed: true, gap_mm: 18.0, interference_mm3: 0 }],
    violations: [],
  });
  await bootPromise;
  assert.ok(
    children.get("#cpq-verdict-host").innerHTML.includes("BLOCKED BY 3D GEOMETRY"),
    "Stale request #1 must NOT overwrite request #2 blocked verdict",
  );
  assert.ok(
    !children.get("#cpq-verdict-host").innerHTML.includes("VERIFIED — READY TO QUOTE"),
    "Stale verified banner must never replace clashing preset verdict",
  );
});

await test("Cycle 1: MES & Field place live 3D heroes above the fold, PM flags overdue equipment, and card <h2> titles have zero raw endpoint clutter", async () => {
  // MES above-the-fold order + Op:/QA: labels
  const { renderMes } = await import(pathToFileURL(path.join(ERP_ROOT, "views/mes.js")).href);
  const mesStage = makeStageStub();
  const cleanup = await renderMes(mesStage, makeCtxStub(serverShapedApi), () => false);
  const mesShell = mesStage.innerHTML;
  assert.ok(mesShell.indexOf("mes-hero-grid") < mesShell.indexOf("mes-kpi-host"), "MES 3D Hero stage must appear before KPI summary strip");
  const mesAll = mesStage.allRenderedHtml;
  assert.ok(mesAll.includes("Op: Paused") && mesAll.includes("QA: Pending"), "MES console must display clearly labeled Op: and QA: badges");
  if (typeof cleanup === "function") cleanup();

  // Field above-the-fold order + clickable quote summary pill
  const { renderField } = await import(pathToFileURL(path.join(ERP_ROOT, "views/field.js")).href);
  const fieldStage = makeStageStub();
  await renderField(fieldStage, makeCtxStub(serverShapedApi), () => false);
  assert.ok(
    fieldStage.innerHTML.indexOf("field-hero-grid") < fieldStage.innerHTML.indexOf("field-resolution-host"),
    "Field 3D Hero stage must appear before ECO spare quote card",
  );
  assert.ok(fieldStage.allRenderedHtml.includes("Quote Ready:") && fieldStage.allRenderedHtml.includes("3-Hop ECO"), "Field meta bar should render Quote Ready summary pill");

  // PM Overdue badge on EQ-CNC-US01 (512.5h >= 500h)
  const wmsPmSrc = fs.readFileSync(path.join(ERP_ROOT, "views/wms_pm.js"), "utf8");
  assert.ok(wmsPmSrc.includes('badge("PM Overdue", "warn")'), "PM equipment cards must render amber PM Overdue badge when meter >= threshold");

  // Zero raw HTTP endpoint clutter inside <h2 class="card-title"> across all views
  for (const [relPath] of expectedViews) {
    const src = fs.readFileSync(path.join(ERP_ROOT, relPath), "utf8");
    const h2Matches = [...src.matchAll(/<h2\s+class="card-title"[^>]*>([\s\S]*?)<\/h2>/g)];
    for (const m of h2Matches) {
      assert.ok(
        !/POST\s+\/api\/|\/api\/docs\/pdf\/|\/sap\/opu\/odata4\//.test(m[1]),
        `Raw endpoint clutter found inside <h2 class="card-title"> in ${relPath}: ${m[1]}`,
      );
    }
  }
});

await test("Cycle 2: Precision polishes (sidebar label, Overview KPI, ECO cm3 formatting, tablet dropdowns, MRP grid, MES badge alignment, toast dedup)", async () => {
  // 1. Sidebar item 07 unclipped label
  const html = fs.readFileSync(path.join(ERP_ROOT, "index.html"), "utf8");
  assert.ok(html.includes('<span class="nav-label">Compliance &amp; PDFs</span>'), "Sidebar item 07 should be renamed to 'Compliance & PDFs'");

  // 2. Overview Inventory Subledger KPI
  const { renderOverview } = await import(pathToFileURL(path.join(ERP_ROOT, "views/overview.js")).href);
  const ovStage = makeStageStub();
  const ovCleanup = await renderOverview(ovStage, makeCtxStub(serverShapedApi), () => false);
  assert.ok(ovStage.allRenderedHtml.includes("1/1 Reconciled"), "Overview should show concise 'X/Y Reconciled' value");
  assert.ok(ovStage.allRenderedHtml.includes("4 MATDOC pools · GL 0.00 proof"), "Overview should show pool count and GL proof in meta");
  if (typeof ovCleanup === "function") ovCleanup();

  // 3. ECO large volume cm³ formatting (with exact mm³ in meta)
  const { renderEtoEcm } = await import(pathToFileURL(path.join(ERP_ROOT, "views/eto_ecm.js")).href);
  const ecoApi = {
    etoProjects: async () => ({ projects: [] }),
    ecos: async () => ({
      items: [{
        eco: { id: "ECO-BIG", part_id: "VT-DRUM", from_rev: "A", to_rev: "B", title: "Big Rib", description: "Rib", reason: "safety", interchangeability: { kind: "non_interchangeable" }, status: "approved", currency: "USD" },
        blast_report: {
          geometry: { shape_changed: true, added_mm3: 1683100.0, removed_mm3: 269720.0, moved_mm: 4.5, surface_moved_mm: 4.5, added_count: 1, removed_count: 0, changed_solids: ["drum"], summary_text: "Changed" },
          financial_impact: { currency: "USD", scrap_writeoff: "0", rework_cost: "0", po_exposure: "0", po_amendment_cost_delta: "0", unit_cost_delta: "0", total_transition_cost: "0", total_financial_exposure: "0" },
          bom_diff: { bom_cost_delta: "0", diffs: [] },
          affected_stock: [],
          affected_po_lines: [],
          affected_work_orders: [],
        },
        before_mesh_url: "/cad/b.mesh",
        after_mesh_url: "/cad/a.mesh",
      }],
    }),
  };
  const ecoStage = makeStageStub();
  await renderEtoEcm(ecoStage, makeCtxStub(ecoApi), () => false);
  assert.ok(ecoStage.allRenderedHtml.includes("1,683.1 cm³") && ecoStage.allRenderedHtml.includes("269.7 cm³"), "ECO >=100k mm³ volumes should format compactly as cm³");
  assert.ok(ecoStage.allRenderedHtml.includes("1,683,100 mm³"), "ECO exact mm³ should remain visible in meta");
  assert.ok(ecoStage.allRenderedHtml.includes("eco-delta-grid"), "ECO delta cards should carry eco-delta-grid class");

  // 4-6. CSS rules for tablet dropdowns, MRP What-If grid, and MES clearance header
  const css = fs.readFileSync(path.join(ERP_ROOT, "styles.css"), "utf8");
  assert.match(css, /#role-select\s*\{\s*max-width:\s*138px/, "Tablet <=960px #role-select should be max-width 138px");
  assert.match(css, /#entity-select\s*\{\s*max-width:\s*145px/, "Tablet <=960px #entity-select should be max-width 145px");
  assert.match(css, /\.mrp-whatif-grid\s*\{\s*grid-template-columns:\s*1\.65fr\s+1\.15fr\s+0\.65fr\s+1\.05fr\s+0\.85fr\s+1fr/, "Missing proportional MRP What-If grid");
  assert.match(css, /\.mes-clearance-card-header\s*\{[\s\S]*?align-items:\s*flex-start/, "Missing aligned MES clearance card header");

  // 7. Toast deduplication on role/persona switch
  const appSrc = fs.readFileSync(path.join(ERP_ROOT, "app.js"), "utf8");
  assert.ok(appSrc.includes("data-toast-key") && appSrc.includes('key: "role"') && appSrc.includes("durationMs: 2200"), "app.js must de-stack role/persona toasts with 2200ms auto-dismiss");
});

console.log(`\nSummary: ${passed} passed, ${failed} failed.`);
if (failed > 0) process.exit(1);
