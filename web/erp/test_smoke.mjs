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
  assert.ok(rbacErr.includes("Access denied (HTTP 403)") && rbacErr.includes("Role: agent") && rbacErr.includes("missing PostJournal"));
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
  // Wave 10 Deep SAP Interactive Transactions & Material Master 360° mocks
  parts: async () => ({
    count: 2,
    parts: [
      { part_id: "VT-MCR-600", description: "Motorized Cable Reel 600mm", unit: "ea", on_hand_total: "4", total_value: "9600.00", currencies: ["USD"], plants: ["US-01"], open_po_count: 1, open_wo_count: 1, open_so_count: 1, mesh_url: "/cad/vt-mcr-600.mesh", has_sap_anomalies: false },
      { part_id: "VT-MOTOR", description: "IEC100 Drive Motor", unit: "ea", on_hand_total: "10", total_value: "1500.00", currencies: ["USD"], plants: ["US-01"], open_po_count: 1, open_wo_count: 0, open_so_count: 0, mesh_url: null, has_sap_anomalies: true },
    ],
  }),
  part360: async (partId) => ({
    part: { part_id: partId, description: "Motorized Cable Reel 600mm", unit: "ea", mesh_url: "/cad/vt-mcr-600.mesh", standard_unit_cost: "2400.00", moving_avg_unit_cost: "2380.0000" },
    stock_positions: [{ company: "US01", plant: "US-01", storage_location: "FG", bucket: { kind: "unrestricted" }, base_unit: "ea", currency: "USD", on_hand: "4", reserved: "1", available: "3", total_value: "9520.00", layers: [{ layer_id: "L1", received_at: "2026-03-01", remaining_qty: "4", unit_cost: "2380.00", remaining_value: "9520.00" }] }],
    bom_components: [{ part_id: "VT-MOTOR", description: "IEC100 Drive Motor", qty_per: "1", scrap_rate: "0", effective_qty_per: "1", unit: "ea", unit_cost: "450.00", extended_cost: "450.00" }],
    where_used: [{ parent_part_id: "VT-CRANE-SYS", parent_description: "Port Crane System", via_child_part_id: partId, qty_per: "2", effective_qty_per: "2", cumulative_qty_per: "2", depth: 1 }],
    cost_rollup: { material_cost: "1800.00", conversion_cost: "600.00", direct_labor_cost: "350.00", machine_overhead_cost: "250.00", total_unit_cost: "2400.00", currency: "USD", method: "CK11N_STANDARD_ROLLUP", as_of: "2026-12-31" },
    open_purchase_orders: [],
    open_work_orders: [],
    open_sales_orders: [],
    md04: { available: true, planning_date: "2026-06-15", list: { part_id: partId, plant: "US-01", llc: 0, safety_stock: "2", rows: [] }, planned_orders: [], pegging_links: [], exceptions: [] },
    sap_anomalies: [],
  }),
  financeJournal: async () => ({
    entries: [
      {
        id: "JE-FB50-US01-001",
        event_id: "ev-1",
        event_type: "journal.posted",
        doc_type: "SA",
        company: "US01",
        posting_date: "2027-01-05",
        document_date: "2027-01-05",
        period: "2027-01",
        reference: "ACCR-01",
        description: "Open period manual accrual",
        posted_by: "workbench-admin",
        is_reversed: false,
        reversed_by: null,
        reversal_of: null,
        total_debit: "250.00",
        total_credit: "250.00",
        balanced: true,
        lines: [
          { account: "5300", account_name: "Payroll Expense", debit: "250.00", credit: "0", currency: "USD", functional_debit: "250.00", functional_credit: "0", functional_currency: "USD", cost_center: "CC-ADMIN", memo: "Accrual" },
          { account: "1100", account_name: "Cash & Cash Equivalents", debit: "0", credit: "250.00", currency: "USD", functional_debit: "0", functional_credit: "250.00", functional_currency: "USD", memo: "Accrual" },
        ],
      },
    ],
    summary: { entry_count: 1, line_count: 2, total_debit: "250.00", total_credit: "250.00", distinct_accounts: 2, balanced: true },
  }),
  postFinanceJournal: async (body) => ({
    event_id: "ev-fb01-1",
    entry: { id: "JE-FB50-US01-NEW", company: body.company, posting_date: body.posting_date },
    trial_balance: { company: body.company, as_of: body.posting_date, functional_currency: "USD", total_debits: "1250.00", total_credits: "1250.00", variance: "0.00", is_balanced: true },
    events_emitted: 1,
  }),
  reverseFinanceJournal: async (id, body) => ({
    event_id: "ev-fb08-1",
    reversal_of: id,
    entry: { id: `REV-${id}`, company: body?.company || "US01", posting_date: "2027-01-05" },
    trial_balance: { company: body?.company || "US01", as_of: "2027-01-05", functional_currency: "USD", total_debits: "1500.00", total_credits: "1500.00", variance: "0.00", is_balanced: true },
    events_emitted: 1,
  }),
  financePeriods: async () => {
    const periodCols = [
      "2026-01", "2026-02", "2026-03", "2026-04", "2026-05", "2026-06",
      "2026-07", "2026-08", "2026-09", "2026-10", "2026-11", "2026-12", "2027-01",
    ];
    const mkCells = () => periodCols.map((p) => ({
      period: p,
      year: Number(p.slice(0, 4)),
      month: Number(p.slice(5)),
      status: p === "2027-01" ? "open" : "closed",
      posting_allowed: p === "2027-01",
      journal_count: p === "2027-01" ? 1 : 3,
      total_debit: "1000.00",
      total_credit: "1000.00",
      closed_by: p === "2027-01" ? null : "workbench-admin",
      closed_at: p === "2027-01" ? null : "2026-12-31T23:59:00Z",
    }));
    return {
      fiscal_year: 2026,
      as_of: "2026-12-31",
      next_open_period: "2027-01",
      period_columns: periodCols,
      companies: [
        { company: "US01", legal_name: "VoltTrack US Inc.", functional_currency: "USD", closed_count: 12, soft_closed_count: 0, open_count: 1, periods: mkCells() },
        { company: "DE01", legal_name: "VoltTrack GmbH", functional_currency: "EUR", closed_count: 12, soft_closed_count: 0, open_count: 1, periods: mkCells() },
        { company: "MX01", legal_name: "VoltTrack Monterrey SA", functional_currency: "MXN", closed_count: 12, soft_closed_count: 0, open_count: 1, periods: mkCells() },
      ],
      fx_revaluation_preview: {
        non_mutating: true,
        as_of: "2026-12-31",
        reporting_currency: "USD",
        cta_account: "3200",
        unrealized_fx_account: "6110",
        entities: [
          { company: "DE01", legal_name: "VoltTrack GmbH", functional_currency: "EUR", reporting_currency: "USD", book_balance_local: "120000.00", average_fx_rate: "1.080000", closing_fx_rate: "1.100000", book_usd: "129600.00", revalued_usd: "132000.00", unrealized_delta_usd: "2400.00", cta_adjustment_3200: "2400.00", open_foreign_items_count: 0, open_foreign_unrealized_6110: "0.00" },
        ],
        open_foreign_items: [],
        total_cta_delta_usd: "2400.00",
        total_unrealized_fx_6110: "0.00",
      },
    };
  },
  createPurchaseOrder: async (body) => ({
    purchase_order: {
      id: "PO-US01-NEW1",
      company: body.company || "US01",
      plant: body.plant || "US-01",
      vendor_id: body.vendor_id,
      currency: "USD",
      status: body.auto_approve ? "approved" : "draft",
      lines: [{ line_no: 1, part_id: body.part_id, ordered_qty: String(body.qty), received_qty: "0", invoiced_qty: "0", unit: "ea", unit_price: String(body.unit_price) }],
    },
    total_ordered: "750.00",
    currency: "USD",
    events_emitted: 2,
  }),
  receiveGoods: async (body) => ({
    movement: { event_id: "ev-migo-1", sap_code: "101", movement_type: "goods_receipt_po", po_id: body.po_id, company: "US01", plant: body.plant || "US-01", storage_location: body.sloc, part_id: body.part_id, qty: String(body.qty), unit: "ea", unit_cost: String(body.unit_cost || "150.00"), total_value: "750.00", currency: "USD", posting_date: body.posting_date || "2027-01-05" },
    journal_id: "JE-GR-001",
    journal_entry: { id: "JE-GR-001", lines: [{ account: "1300", debit: "750.00", credit: "0", functional_debit: "750.00", functional_credit: "0", functional_currency: "USD", memo: "GR 101" }, { account: "2110", debit: "0", credit: "750.00", functional_debit: "0", functional_credit: "750.00", functional_currency: "USD", memo: "GR/IR 101" }] },
    po_status: "received",
    subledger_gl_variance: "0.00",
    is_reconciled: true,
    events_emitted: 3,
  }),
  executeStoRescue: async (body) => ({
    sto_id: "STO-RESCUE-001",
    intercompany: true,
    from_company: "US01",
    from_plant: body.from_plant,
    to_company: "MX01",
    to_plant: body.to_plant,
    to_sloc: "MAIN",
    part_id: body.part_id,
    qty: String(body.qty),
    unit: "ea",
    posting_date: "2027-01-05",
    donor_remaining: "15",
    receiver_on_hand: "5",
    donor_subledger_gl_variance: "0.00",
    receiver_subledger_gl_variance: "0.00",
    all_gl_reconciled: true,
    ship_event_ids: ["ev-641"],
    receive_event_ids: ["ev-101-sto"],
    journal_ids: ["JE-STO-US01", "JE-STO-MX01"],
    events_emitted: 5,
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
await test("Area, workspace and section are ordered and role presets remain separate", () => {
  const html = fs.readFileSync(path.join(ERP_ROOT, "index.html"), "utf8");
  const routes = [...html.matchAll(/data-route="([^"]+)"/g)].map(m => m[1]);
  assert.deepEqual(routes, ["overview", "copilots", "configurator", "eto-ecm", "mrp", "ledger",
    "mes", "wms-pm", "sap-atp", "field", "finance", "compliance"]);
  assert.deepEqual([...html.matchAll(/id="open-([a-z]+)"/g)].map(m => m[1]), ["engineering", "operations", "books"]);
  assert.ok(html.indexOf('id="area-menu"') < html.indexOf('id="workspace-name"'));
  assert.ok(html.indexOf('id="workspace-name"') < html.indexOf('data-route="overview"'));
  for (const persona of ["engineer", "buyer", "planner", "shop_floor", "cfo", "mx_sales"]) {
    assert.match(html, new RegExp(`data-persona="${persona}"`), `Missing Persona Cockpit button '${persona}'`);
  }
  const appSrc = fs.readFileSync(path.join(ERP_ROOT, "app.js"), "utf8");
  assert.ok(appSrc.includes("syncRoleLabel") && appSrc.includes("activatePersona"), "Test role label must track presets");
});

await test("Cycle 1: CSS defines 4-col KPI grid, 3-col PDF grid, responsive <=960px topbar, wrapping workspace name, and active pill contrast", () => {
  const css = fs.readFileSync(path.join(ERP_ROOT, "styles.css"), "utf8");
  assert.match(css, /grid-template-columns:\s*repeat\(4,\s*minmax\(0,\s*1fr\)\)/, "Missing explicit 4-col desktop .kpi-grid");
  assert.match(css, /\.pdf-grid\s*\{[\s\S]*?repeat\(3,\s*minmax\(0,\s*1fr\)\)/, "Missing symmetric 3-col .pdf-grid");
  assert.match(css, /\.source-name\s*\{[^}]*overflow-wrap:\s*anywhere/);
  assert.match(css, /#compact-source\s*\{[^}]*text-overflow:\s*ellipsis/);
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
  // 1. Compliance destination
  const html = fs.readFileSync(path.join(ERP_ROOT, "index.html"), "utf8");
  assert.ok(html.includes('<span class="nav-label">Compliance</span>'), "The Compliance destination should match its heading");

  // 2. Overview Inventory Subledger KPI
  const { renderOverview } = await import(pathToFileURL(path.join(ERP_ROOT, "views/overview.js")).href);
  const ovStage = makeStageStub();
  const ovCleanup = await renderOverview(ovStage, makeCtxStub(serverShapedApi), () => false);
  assert.ok(ovStage.allRenderedHtml.includes("1/1 Reconciled"), "Overview should show concise 'X/Y Reconciled' value");
  assert.ok(ovStage.allRenderedHtml.includes("4 active positions · matched to GL"), "Overview should show position count and GL match in meta");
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
  assert.ok(html.indexOf('id="access-menu"') < html.indexOf('id="role-select"'));
  assert.ok(html.includes('aria-label="Filter events by company"'));
  assert.match(css, /\.mrp-whatif-grid\s*\{\s*grid-template-columns:\s*1\.65fr\s+1\.15fr\s+0\.65fr\s+1\.05fr\s+0\.85fr\s+1fr/, "Missing proportional MRP What-If grid");
  assert.match(css, /\.mes-clearance-card-header\s*\{[\s\S]*?align-items:\s*flex-start/, "Missing aligned MES clearance card header");

  // 7. Toast deduplication on role/persona switch
  const appSrc = fs.readFileSync(path.join(ERP_ROOT, "app.js"), "utf8");
  assert.ok(appSrc.includes("data-toast-key") && appSrc.includes('key: "role"') && appSrc.includes("durationMs: 2200"), "app.js must de-stack role/persona toasts with 2200ms auto-dismiss");
});

// 12. Wave 10 Top-Down UX Foundation assertions
await test("UX Foundation: 2-mode density tokens (comfortable & dense), zebra/guides/compact KPI ribbon, and MES 48px touch safeguards", () => {
  const html = fs.readFileSync(path.join(ERP_ROOT, "index.html"), "utf8");
  assert.match(html, /data-density="comfortable"/, "index.html must default to data-density='comfortable'");
  assert.match(html, /id="density-toggle"/, "index.html missing #density-toggle segmented control");
  assert.match(html, /data-density-mode="comfortable"/, "Missing Comfortable density button");
  assert.match(html, /data-density-mode="dense"/, "Missing Dense density button");

  const css = fs.readFileSync(path.join(ERP_ROOT, "styles.css"), "utf8");
  assert.match(css, /\[data-density="comfortable"\]/, "styles.css missing [data-density='comfortable'] token block");
  assert.match(css, /\[data-density="dense"\]/, "styles.css missing [data-density='dense'] token block");

  for (const token of [
    "--row-py",
    "--row-px",
    "--table-fs",
    "--body-fs",
    "--card-p",
    "--card-gap",
    "--stage-p",
    "--kpi-p",
    "--kpi-val-fs",
    "--btn-h",
    "--sidebar-w",
    "--nav-py",
    "--topbar-h",
  ]) {
    assert.ok(css.includes(token), `styles.css missing required density CSS token '${token}'`);
  }

  // Comfortable ~45px rows (12px 14px) and Dense ~27px rows (4px 8px) + zebra + faint column guides + compact KPI ribbon
  assert.match(css, /--row-py:\s*12px[\s\S]*?--row-px:\s*14px/, "Comfortable density must define 12px 14px table cell padding");
  assert.match(css, /\[data-density="dense"\][\s\S]*?--row-py:\s*4px[\s\S]*?--row-px:\s*8px/, "Dense density must define 4px 8px table cell padding");
  assert.match(css, /\[data-density="dense"\]\s+table\.data-table\s+tbody\s+tr:nth-child\(even\)/, "Dense mode missing subtle zebra striping");
  assert.match(css, /\[data-density="dense"\]\s+table\.data-table\s+th:not\(:last-child\)[\s\S]*?border-right:\s*1px solid var\(--line-faint\)/, "Dense mode missing faint vertical column guides");
  assert.match(css, /\[data-density="dense"\]\s+\.kpi-grid\s+\.kpi-card/, "Dense mode missing compact horizontal KPI ribbon rules");

  // Non-negotiable MES 48px touch-target preservation in BOTH comfortable and dense modes
  for (const sel of [".mes-action-btn", ".mes-station-chip", ".mes-qa-btn", ".mes-op-btn", ".mes-station-pill", "#mes .btn"]) {
    assert.ok(css.includes(`[data-density="dense"] ${sel}`), `Dense mode missing MES 48px touch safeguard for '${sel}'`);
  }
  assert.match(css, /\[data-density="dense"\]\s+\.mes-action-btn[\s\S]*?min-height:\s*48px/, "MES touch buttons must remain min-height: 48px in dense mode");
});

await test("UX Foundation: 3-way Light/Dark/System theme controls, live matchMedia listener, calibrated dark tokens, syntax tokens & focus outlines", () => {
  const html = fs.readFileSync(path.join(ERP_ROOT, "index.html"), "utf8");
  assert.match(html, /data-theme-mode="light"/, "Missing Light theme segmented button");
  assert.match(html, /data-theme-mode="dark"/, "Missing Dark theme segmented button");
  assert.match(html, /data-theme-mode="system"/, "Missing System theme segmented button");
  assert.ok(html.includes("☀") && html.includes("☾") && html.includes("◐"), "Missing ☀ / ☾ / ◐ theme icons");

  const appSrc = fs.readFileSync(path.join(ERP_ROOT, "app.js"), "utf8");
  assert.ok(appSrc.includes("bomcad.erp.themeMode"), "app.js must persist theme mode in bomcad.erp.themeMode");
  assert.ok(appSrc.includes("prefers-color-scheme: dark"), "app.js must listen to prefers-color-scheme: dark");
  assert.ok(appSrc.includes("syncAllViewerThemes"), "app.js must sync all <bomcad-viewer> themes");

  const css = fs.readFileSync(path.join(ERP_ROOT, "styles.css"), "utf8");
  for (const hex of ["#0b1014", "#121920", "#18222b", "#202d38", "#1e2a35"]) {
    assert.ok(css.toLowerCase().includes(hex), `Dark mode missing calibrated elevation token '${hex}'`);
  }
  assert.ok(css.includes("rgba(255, 255, 255, 0.024)") && css.includes("rgba(18, 32, 38, 0.025)"), "Missing calibrated light & dark --zebra tokens");
  for (const tok of [".tok-tag", ".tok-attr", ".tok-val", ".tok-key", ".tok-str", ".tok-num"]) {
    assert.ok(css.includes(tok), `styles.css missing calibrated syntax highlight token '${tok}'`);
  }
  assert.match(css, /:focus-visible\s*\{[\s\S]*?outline:\s*2px solid var\(--accent-ink\)/, "Missing high-contrast 2px focus outline rule");
});

await test("UX Foundation: Collapsible sidebar with visible workspace ([), topbar ⌘K trigger, and workbench context hooks", () => {
  const html = fs.readFileSync(path.join(ERP_ROOT, "index.html"), "utf8");
  assert.match(html, /id="sidebar-collapse-btn"/, "Missing #sidebar-collapse-btn in sidebar");
  assert.match(html, /id="palette-trigger"/, "Missing #palette-trigger ⌘K pill in topbar");
  assert.match(html, /id="command-palette"/, "Missing #command-palette modal in index.html");

  const css = fs.readFileSync(path.join(ERP_ROOT, "styles.css"), "utf8");
  assert.match(css, /body\.sidebar-collapsed\s+\.sidebar\s*\{\s*display:\s*none/);
  assert.match(css, /\.sidebar-collapsed #compact-source\s*\{\s*display:\s*block/);

  const appSrc = fs.readFileSync(path.join(ERP_ROOT, "app.js"), "utf8");
  for (const hook of ["get density()", "setDensity(", "get themeMode()", "setThemeMode(", "openPalette(", "openPart360("]) {
    assert.ok(appSrc.includes(hook), `app.js workbench context missing '${hook}'`);
  }
  assert.ok(appSrc.includes("bomcad.erp.density") && appSrc.includes("bomcad.erp.sidebarCollapsed"), "app.js missing density/sidebar persistence keys");
});

await test("UX Foundation: lib/palette.js SAP T-code catalog (40+), fuzzy/prefix matching, modules, personas, entities, display controls & dynamic parts", async () => {
  const pal = await import(pathToFileURL(path.join(ERP_ROOT, "lib/palette.js")).href);
  assert.ok(Array.isArray(pal.SAP_TCODES) && pal.SAP_TCODES.length >= 40, `Expected >=40 SAP T-codes, got ${pal.SAP_TCODES?.length}`);
  assert.equal(pal.WORKBENCH_MODULES.length, 12, "Expected all 12 ERP modules in palette");
  assert.equal(pal.PERSONA_COMMANDS.length, 6, "Expected all 6 personas in palette");

  const catalog = pal.buildPaletteCatalog({
    companies: [
      { code: "US01", legal_name: "VoltTrack US Inc.", functional_currency: "USD" },
      { code: "DE01", legal_name: "VoltTrack GmbH", functional_currency: "EUR" },
      { code: "MX01", legal_name: "VoltTrack MX SA", functional_currency: "MXN" },
    ],
    parts: [
      { part_id: "VT-MOTOR-IEC100", description: "IEC100 Drive Motor", revision: "B", category: "Electrical" },
      { part_id: "VT-MCR-600", description: "Motorized Cable Reel 600mm", revision: "A", category: "Assembly" },
    ],
  });

  // Exact T-code route verification across core SAP S/4HANA & B1 shortcuts
  const expectedTcodeRoutes = [
    ["MD04", "mrp"],
    ["MD01N", "mrp"],
    ["CM25", "mrp"],
    ["MB51", "ledger"],
    ["MATDOC", "ledger"],
    ["ME21N", "ledger"],
    ["MIRO", "ledger"],
    ["ACDOCA", "finance"],
    ["FB01", "finance"],
    ["F.01", "finance"],
    ["FAGL_FCV", "finance"],
    ["CU50", "configurator"],
    ["CC01", "eto-ecm"],
    ["CJ20N", "eto-ecm"],
    ["VA01", "sap-atp"],
    ["OITM", "sap-atp"],
    ["WE02", "sap-atp"],
    ["EDOC", "compliance"],
    ["CFDI", "compliance"],
    ["XRECHNUNG", "compliance"],
    ["IE01", "field"],
    ["CO11N", "mes"],
    ["LT01", "wms-pm"],
    ["IW31", "wms-pm"],
    ["JOULE", "copilots"],
  ];

  for (const [tcode, expectedRoute] of expectedTcodeRoutes) {
    const hits = pal.searchPaletteItems(catalog, tcode);
    assert.ok(hits.length > 0, `Palette search for '${tcode}' returned no matches`);
    assert.equal(hits[0].code, tcode, `Top hit for '${tcode}' should be '${tcode}', got '${hits[0].code}'`);
    assert.equal(hits[0].route, expectedRoute, `T-code '${tcode}' should route to '${expectedRoute}', got '${hits[0].route}'`);
  }

  // MM03 & MARA open Part 360° lookup
  for (const partCode of ["MM03", "MARA"]) {
    const hits = pal.searchPaletteItems(catalog, partCode);
    assert.equal(hits[0].code, partCode);
    assert.equal(hits[0].kind, "part360", `${partCode} must trigger part360 action`);
  }

  // Fuzzy & prefix matching
  const fuzzyAcdo = pal.searchPaletteItems(catalog, "acdc");
  assert.ok(fuzzyAcdo.some((h) => h.code === "ACDOCA"), "Fuzzy search 'acdc' should match ACDOCA");

  const prefixCo11 = pal.searchPaletteItems(catalog, "co11");
  assert.equal(prefixCo11[0].code, "CO11N", "Prefix search 'co11' should rank CO11N #1");

  // Display controls, personas, entities, and dynamic parts
  const denseHits = pal.searchPaletteItems(catalog, "density dense");
  assert.equal(denseHits[0].commandId, "density:dense", "Searching 'density dense' must match Density: Dense");

  const darkHits = pal.searchPaletteItems(catalog, "theme dark");
  assert.equal(darkHits[0].commandId, "theme:dark", "Searching 'theme dark' must match Theme: Dark");

  const partHits = pal.searchPaletteItems(catalog, "VT-MOTOR-IEC100");
  assert.equal(partHits[0].kind, "part360");
  assert.equal(partHits[0].partId, "VT-MOTOR-IEC100", "Dynamic workspace parts must be searchable and target Part 360°");

  const cfoHits = pal.searchPaletteItems(catalog, "cfo");
  assert.ok(cfoHits.some((h) => h.kind === "persona" && h.personaId === "cfo"), "Searching 'cfo' must include Switch Persona: CFO");

  const ui = await import(pathToFileURL(path.join(ERP_ROOT, "lib/ui.js")).href);
  assert.ok(ui.tcodeBadge("MD04").includes("tcode-pill") && ui.tcodeBadge("MD04").includes("MD04"));
  assert.ok(ui.partLink("VT-MCR-600").includes('data-part-360="VT-MCR-600"'));
});

// 13. Wave 10 Deep SAP Interactive Transactions & Material Master 360° assertions
await test("Wave 10: lib/api.js wires all 9 live Phase 3 endpoints with exact methods, URLs, and query/body encoding", async () => {
  const { BomcadApiClient } = await import(pathToFileURL(path.join(ERP_ROOT, "lib/api.js")).href);
  const calls = [];
  const origFetch = globalThis.fetch;
  try {
    globalThis.fetch = async (url, opts) => {
      calls.push({ url, method: opts.method, body: opts.body ? JSON.parse(opts.body) : null });
      return {
        ok: true,
        status: 200,
        headers: new Headers({ "content-type": "application/json" }),
        json: async () => ({ ok: true, data: { ok: true } }),
      };
    };
    const client = new BomcadApiClient({ baseUrl: "http://127.0.0.1:8080", getRole: () => "admin" });

    await client.parts({ company: "US01", q: "VT" });
    await client.part360("VT-MCR/600");
    await client.financeJournal({ company: "US01", account: "1300", period: "2027-01" });
    await client.postFinanceJournal({ company: "US01", posting_date: "2027-01-05", lines: [] });
    await client.reverseFinanceJournal("JE-001", { company: "US01", reason: "test" });
    await client.financePeriods({ company: "US01" });
    await client.createPurchaseOrder({ company: "US01", vendor_id: "V-1", part_id: "VT-MOTOR", qty: "5", unit_price: "150", auto_approve: true });
    await client.receiveGoods({ po_id: "PO-1", part_id: "VT-MOTOR", sloc: "RAW", qty: "5" });
    await client.executeStoRescue({ from_plant: "US-01", to_plant: "MX-01", part_id: "VT-SR-08", qty: "5" });

    assert.equal(calls.length, 9, `Expected 9 API calls, got ${calls.length}`);
    assert.deepEqual(calls.map((c) => [c.method, c.url]), [
      ["GET", "http://127.0.0.1:8080/api/parts?company=US01&q=VT"],
      ["GET", "http://127.0.0.1:8080/api/parts/VT-MCR%2F600/360"],
      ["GET", "http://127.0.0.1:8080/api/finance/journal?company=US01&account=1300&period=2027-01"],
      ["POST", "http://127.0.0.1:8080/api/finance/journal"],
      ["POST", "http://127.0.0.1:8080/api/finance/journal/JE-001/reverse"],
      ["GET", "http://127.0.0.1:8080/api/finance/periods?company=US01"],
      ["POST", "http://127.0.0.1:8080/api/procure/orders"],
      ["POST", "http://127.0.0.1:8080/api/procure/receive"],
      ["POST", "http://127.0.0.1:8080/api/sales/sto-rescue"],
    ]);
  } finally {
    globalThis.fetch = origFetch;
  }
});

// Interactive DOM stub helper for clicking tabs/buttons & submitting forms in Node
function makeInteractiveStageStub() {
  let html = "";
  const elementRegistry = new Map();
  const selectorHandlers = new Map();
  const inputOverrides = new Map();

  const registerBtn = (sel, dataset = {}) => {
    const handlers = {};
    const ov = inputOverrides.get(sel) || {};
    const el = {
      dataset,
      value: ov.value ?? "",
      checked: ov.checked ?? false,
      open: false,
      innerHTML: "",
      textContent: "",
      disabled: false,
      classList: { add() {}, remove() {}, toggle() {} },
      setAttribute() {},
      getAttribute() { return ""; },
      querySelector() { return null; },
      querySelectorAll() { return []; },
      addEventListener(ev, fn) {
        if (!handlers[ev]) handlers[ev] = [];
        handlers[ev].push(fn);
      },
      async trigger(ev, evObj = { preventDefault() {}, target: null }) {
        for (const fn of [...(handlers[ev] || [])]) {
          await fn(evObj);
        }
      },
    };
    elementRegistry.set(sel, el);
    return el;
  };

  return {
    get innerHTML() { return html; },
    set innerHTML(v) {
      html = String(v);
      elementRegistry.clear();
      selectorHandlers.clear();
    },
    registerInput(id, { value = "", checked = false } = {}) {
      const sel = `#${id}`;
      inputOverrides.set(sel, { value, checked });
      const existing = elementRegistry.get(sel);
      if (existing) {
        existing.value = value;
        existing.checked = checked;
        return existing;
      }
      return registerBtn(sel);
    },
    getBtn(sel, dataset = {}) {
      const key = `${sel}::${JSON.stringify(dataset)}`;
      return selectorHandlers.get(key) || elementRegistry.get(sel);
    },
    querySelector(sel) {
      if (!elementRegistry.has(sel)) registerBtn(sel);
      return elementRegistry.get(sel);
    },
    querySelectorAll(sel) {
      // Parse matching elements with data-* attributes from rendered HTML for accurate click delegation
      const list = [];
      if (sel === "[data-fin-top-tab]") {
        for (const m of html.matchAll(/data-fin-top-tab="([^"]+)"/g)) {
          const el = registerBtn(`${sel}:${m[1]}`, { finTopTab: m[1] });
          selectorHandlers.set(`${sel}::${JSON.stringify({ finTopTab: m[1] })}`, el);
          list.push(el);
        }
      } else if (sel === "[data-wmspm-tab]") {
        for (const m of html.matchAll(/data-wmspm-tab="([^"]+)"/g)) {
          const el = registerBtn(`${sel}:${m[1]}`, { wmspmTab: m[1] });
          selectorHandlers.set(`${sel}::${JSON.stringify({ wmspmTab: m[1] })}`, el);
          list.push(el);
        }
      } else if (sel === "[data-fb08-reverse]") {
        for (const m of html.matchAll(/data-fb08-reverse="([^"]+)"\s+data-fb08-company="([^"]+)"/g)) {
          const ds = { fb08Reverse: m[1], fb08Company: m[2] };
          const el = registerBtn(`${sel}:${m[1]}`, ds);
          selectorHandlers.set(`${sel}::${JSON.stringify(ds)}`, el);
          list.push(el);
        }
      } else if (sel === "[data-exec-rescue]") {
        for (const m of html.matchAll(/data-exec-rescue="([^"]+)"/g)) {
          const ds = { execRescue: m[1] };
          const el = registerBtn(`${sel}:${m[1]}`, ds);
          selectorHandlers.set(`${sel}::${JSON.stringify(ds)}`, el);
          list.push(el);
        }
      }
      return list;
    },
  };
}

await test("Wave 10: finance.js renders Statements, ACDOCA/FB03 + FB01/FB08 live actions, and 13-col OB52 + FAGL_FCV", async () => {
  const { renderFinance } = await import(pathToFileURL(path.join(ERP_ROOT, "views/finance.js")).href);
  const stage = makeInteractiveStageStub();
  let journalCalled = 0;
  let fb01Payload = null;
  let fb08Called = null;
  let periodsCalled = 0;

  const mockApi = {
    ...serverShapedApi,
    financeJournal: async (p) => { journalCalled += 1; return serverShapedApi.financeJournal(p); },
    postFinanceJournal: async (b) => { fb01Payload = b; return serverShapedApi.postFinanceJournal(b); },
    reverseFinanceJournal: async (id, b) => { fb08Called = { id, b }; return serverShapedApi.reverseFinanceJournal(id, b); },
    financePeriods: async (p) => { periodsCalled += 1; return serverShapedApi.financePeriods(p); },
  };

  await renderFinance(stage, makeCtxStub(mockApi), () => false);
  // 1. Default top tab bar includes all 3 sub-tabs
  assert.ok(stage.innerHTML.includes('data-fin-top-tab="statements"'), "Missing Statements & Consolidation sub-tab");
  assert.ok(stage.innerHTML.includes('data-fin-top-tab="journal"'), "Missing Universal Journal (ACDOCA / FB03) sub-tab");
  assert.ok(stage.innerHTML.includes('data-fin-top-tab="periods"'), "Missing Period Close (OB52) & FX Reval (FAGL_FCV) sub-tab");

  // 2. Switch to Universal Journal (ACDOCA / FB03)
  await stage.getBtn("[data-fin-top-tab]", { finTopTab: "journal" }).trigger("click");
  await new Promise((r) => setTimeout(r, 10));
  assert.ok(journalCalled >= 1, "Switching to ACDOCA tab must call api.financeJournal()");
  assert.ok(stage.innerHTML.includes("JE-FB50-US01-001"), "ACDOCA table must render live journal entry ID");
  assert.ok(stage.innerHTML.includes("Reverse (FB08)"), "ACDOCA table must render inline Reverse (FB08) button");
  assert.ok(stage.innerHTML.includes('id="fb01-form"') && stage.innerHTML.includes('value="2027-01-05"'), "FB01 composer must default posting date to open 2027-01-05");
  assert.ok(stage.innerHTML.includes("Balanced (Δ 0.00)"), "FB01 composer must show live balanced indicator");
  assert.ok(!stage.innerHTML.includes("undefined") && !stage.innerHTML.includes("NaN"), "ACDOCA view leaked undefined/NaN");

  // 3. Submit FB01 live journal entry
  stage.registerInput("fb01-company", { value: "US01" });
  stage.registerInput("fb01-date", { value: "2027-01-05" });
  stage.registerInput("fb01-desc", { value: "Smoke Test Accrual" });
  stage.registerInput("fb01-ref", { value: "SMK-01" });
  await stage.querySelector("#fb01-form").trigger("submit", { preventDefault() {} });
  await new Promise((r) => setTimeout(r, 10));
  assert.ok(fb01Payload && fb01Payload.company === "US01" && fb01Payload.posting_date === "2027-01-05", "FB01 form must submit real POST /api/finance/journal payload");
  assert.ok(stage.innerHTML.includes("JE-FB50-US01-NEW") && stage.innerHTML.includes("TB Balanced · 0.00"), "FB01 result banner must display posted entry ID and 0.00 TB proof");

  // 3b. Verify FB01 renders OB52 closed-period 422 and RBAC 403 cleanly
  const errStage = makeInteractiveStageStub();
  let failMode = "ob52";
  const errApi = {
    ...serverShapedApi,
    postFinanceJournal: async () => {
      if (failMode === "ob52") {
        const e = new Error("Fiscal period 2026-06 is closed (OB52); post in an open period (e.g. 2027-01)");
        e.status = 422;
        throw e;
      }
      const e = new Error("unauthorized: actor workbench-agent lacks permission PostJournal");
      e.status = 403;
      e.role = "agent";
      e.isUnauthorized = true;
      throw e;
    },
  };
  await renderFinance(errStage, { ...makeCtxStub(errApi), role: "agent" }, () => false);
  await errStage.getBtn("[data-fin-top-tab]", { finTopTab: "journal" }).trigger("click");
  await new Promise((r) => setTimeout(r, 10));
  errStage.registerInput("fb01-company", { value: "US01" });
  errStage.registerInput("fb01-date", { value: "2026-06-15" });
  errStage.registerInput("fb01-desc", { value: "Closed period test" });
  await errStage.querySelector("#fb01-form").trigger("submit", { preventDefault() {} });
  await new Promise((r) => setTimeout(r, 10));
  assert.ok(errStage.innerHTML.includes("OB52 Fiscal Period Lock (HTTP 422)"), "FB01 must render OB52 closed-period 422 banner cleanly");

  failMode = "rbac";
  await errStage.querySelector("#fb01-form").trigger("submit", { preventDefault() {} });
  await new Promise((r) => setTimeout(r, 10));
  assert.ok(errStage.innerHTML.includes("Access denied (HTTP 403)") && errStage.innerHTML.includes("Role: agent"), "FB01 must render RBAC 403 banner cleanly");

  // 4. Click inline Reverse (FB08)
  await stage.getBtn("[data-fb08-reverse]", { fb08Reverse: "JE-FB50-US01-001", fb08Company: "US01" }).trigger("click");
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(fb08Called?.id, "JE-FB50-US01-001", "FB08 button must call api.reverseFinanceJournal(id, body)");
  assert.ok(stage.innerHTML.includes("REV-JE-FB50-US01-001"), "FB08 result banner must display reversing entry ID");

  // 5. Switch to Period Close (OB52) & FX Reval (FAGL_FCV)
  await stage.getBtn("[data-fin-top-tab]", { finTopTab: "periods" }).trigger("click");
  await new Promise((r) => setTimeout(r, 10));
  assert.ok(periodsCalled >= 1, "Switching to OB52 tab must call api.financePeriods()");
  for (const col of ["2026-01", "2026-06", "2026-12", "2027-01"]) {
    assert.ok(stage.innerHTML.includes(col), `OB52 calendar matrix missing column '${col}'`);
  }
  for (const co of ["US01", "DE01", "MX01"]) {
    assert.ok(stage.innerHTML.includes(co), `OB52 calendar matrix missing company '${co}'`);
  }
  assert.ok(stage.innerHTML.includes("ob52-pill ob52-closed") && stage.innerHTML.includes("ob52-pill ob52-open"), "OB52 matrix must render Closed and Open pills");
  assert.ok(stage.innerHTML.includes("FAGL_FCV") && stage.innerHTML.includes("2,400.00"), "FAGL_FCV preview table must render entity CTA translation preview");
  assert.ok(!stage.innerHTML.includes("undefined") && !stage.innerHTML.includes("NaN"), "OB52/FAGL_FCV view leaked undefined/NaN");
});

await test("Wave 10: ledger.js renders ME21N Create PO, MIGO 101 Goods Receipt with Dr 1300 / Cr 2110 & 0.00 GL proof, and partLink", async () => {
  const { renderLedger } = await import(pathToFileURL(path.join(ERP_ROOT, "views/ledger.js")).href);
  const stage = makeInteractiveStageStub();
  let createdPoBody = null;
  let receivedBody = null;

  const mockApi = {
    ...serverShapedApi,
    createPurchaseOrder: async (b) => { createdPoBody = b; return serverShapedApi.createPurchaseOrder(b); },
    receiveGoods: async (b) => { receivedBody = b; return serverShapedApi.receiveGoods(b); },
  };

  await renderLedger(stage, makeCtxStub(mockApi), () => false);
  assert.ok(stage.innerHTML.includes('data-part-360="VT-MOTOR"'), "Ledger MATDOC rows must render clickable partLink()");
  assert.ok(stage.innerHTML.includes('id="me21n-form"') && stage.innerHTML.includes('id="migo-form"'), "Ledger procurement section must include ME21N and MIGO 101 forms");

  // Submit ME21N Create PO
  stage.registerInput("me21n-company", { value: "US01" });
  stage.registerInput("me21n-plant", { value: "US-01" });
  stage.registerInput("me21n-vendor", { value: "V-1" });
  stage.registerInput("me21n-part", { value: "VT-MOTOR" });
  stage.registerInput("me21n-qty", { value: "5" });
  stage.registerInput("me21n-price", { value: "150.00" });
  stage.registerInput("me21n-auto-approve", { checked: true });
  await stage.querySelector("#me21n-form").trigger("submit", { preventDefault() {} });
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(createdPoBody?.part_id, "VT-MOTOR", "ME21N form must call api.createPurchaseOrder()");
  assert.equal(createdPoBody?.auto_approve, true);
  assert.ok(stage.innerHTML.includes("PO-US01-NEW1"), "ME21N confirmation banner must show created PO ID");

  // Submit MIGO 101 Goods Receipt
  stage.registerInput("migo-po-id", { value: "PO-US01-NEW1" });
  stage.registerInput("migo-part-id", { value: "VT-MOTOR" });
  stage.registerInput("migo-plant", { value: "US-01" });
  stage.registerInput("migo-sloc", { value: "RAW" });
  stage.registerInput("migo-qty", { value: "5" });
  stage.registerInput("migo-unit-cost", { value: "150.00" });
  stage.registerInput("migo-date", { value: "2027-01-05" });
  await stage.querySelector("#migo-form").trigger("submit", { preventDefault() {} });
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(receivedBody?.po_id, "PO-US01-NEW1", "MIGO 101 form must call api.receiveGoods()");
  assert.ok(stage.innerHTML.includes("MIGO 101 POSTED") && stage.innerHTML.includes("1300") && stage.innerHTML.includes("2110"), "MIGO 101 result must render MATDOC 101 + Dr 1300 / Cr 2110 journal");
  assert.ok(stage.innerHTML.includes("GL Variance 0.00"), "MIGO 101 result must render 0.00 GL variance proof");
});

await test("Goods receipt shows only the outstanding quantity and removes the completed line", async () => {
  const { renderLedger } = await import(pathToFileURL(path.join(ERP_ROOT, "views/ledger.js")).href);
  const stage = makeInteractiveStageStub();
  const [order] = (await serverShapedApi.purchaseOrders()).purchase_orders;
  const partial = { ...order.lines[0], line_no: 2, part_id: "VT-BRACKET", received_qty: "9.5", invoiced_qty: "0" };
  const api = {
    ...serverShapedApi,
    purchaseOrders: async () => [
      { ...order, status: "partially_received", lines: [...order.lines, partial] },
      { ...order, id: "PO-DRAFT", status: "draft", lines: [partial] },
    ],
    receiveGoods: async body => {
      partial.received_qty = "10";
      return serverShapedApi.receiveGoods(body);
    },
  };
  await renderLedger(stage, makeCtxStub(api), () => false);
  assert.match(stage.innerHTML, /value="PO-100::2::VT-BRACKET" selected/);
  assert.doesNotMatch(stage.innerHTML, /value="PO-100::1::|value="PO-DRAFT::/);
  assert.match(stage.innerHTML, /id="migo-qty"[^>]*value="0\.5"/);
  for (const [field, value] of Object.entries({ "po-id": "PO-100", "part-id": "VT-BRACKET", qty: "0.5", sloc: "RAW" })) {
    stage.registerInput("migo-" + field, { value });
  }
  await stage.querySelector("#migo-form").trigger("submit", { preventDefault() {} });
  assert.match(stage.innerHTML, /MIGO 101 POSTED/);
  assert.doesNotMatch(stage.innerHTML, /id="migo-po-preset"|data-migo-prefill=/);
  assert.match(stage.innerHTML, /id="migo-qty"[^>]*value=""/);
});

await test("Wave 10: sap_atp.js executes one-click Cross-Plant STO Rescue (641/101) with dual-entity 0.00 GL proof & handles RBAC 403", async () => {
  const { renderSapAtp } = await import(pathToFileURL(path.join(ERP_ROOT, "views/sap_atp.js")).href);
  const stage = makeInteractiveStageStub();
  let stoPayload = null;

  const mockApi = {
    ...serverShapedApi,
    executeStoRescue: async (b) => { stoPayload = b; return serverShapedApi.executeStoRescue(b); },
  };

  await renderSapAtp(stage, makeCtxStub(mockApi), () => false);
  assert.ok(stage.innerHTML.includes('data-part-360="VT-SR-08"'), "STO rescue rows must render clickable partLink()");
  assert.ok(stage.innerHTML.includes("Execute STO Rescue (641/101)"), "STO rescue rows must include Execute STO Rescue (641/101) button");

  await stage.getBtn("[data-exec-rescue]", { execRescue: "0" }).trigger("click");
  await new Promise((r) => setTimeout(r, 10));
  assert.deepEqual(stoPayload, { from_plant: "US-01", to_plant: "MX-01", part_id: "VT-SR-08", qty: "5" });
  assert.ok(stage.innerHTML.includes("STO-RESCUE-001"), "STO result banner must show STO ID");
  assert.ok(stage.innerHTML.includes("0.00 GL Variance · Both Entities"), "STO result banner must display dual-entity 0.00 GL variance proof");

  // Verify clean RBAC 403 error banner rendering when unauthorized
  const deniedStage = makeInteractiveStageStub();
  const deniedApi = {
    ...serverShapedApi,
    executeStoRescue: async () => {
      const e = new Error("unauthorized: actor workbench-sales lacks permission stock:post");
      e.status = 403;
      e.role = "sales";
      e.isUnauthorized = true;
      throw e;
    },
  };
  await renderSapAtp(deniedStage, { ...makeCtxStub(deniedApi), role: "sales" }, () => false);
  await deniedStage.getBtn("[data-exec-rescue]", { execRescue: "0" }).trigger("click");
  await new Promise((r) => setTimeout(r, 10));
  assert.ok(deniedStage.innerHTML.includes("Access denied (HTTP 403)") && deniedStage.innerHTML.includes("Role: sales"), "Unauthorized STO execution must display clean RBAC 403 banner");
});

await test("Wave 10: app.js Part 360° drawer wires /api/parts/{id}/360, 220px <bomcad-viewer>, all SAP sections, and partLink across all 5 views", () => {
  const appSrc = fs.readFileSync(path.join(ERP_ROOT, "app.js"), "utf8");
  for (const marker of [
    "api.parts(",
    "api.part360(",
    'tcodeBadge("MM03")',
    'tcodeBadge("CS03")',
    'tcodeBadge("CS15")',
    'tcodeBadge("CK11N")',
    'tcodeBadge("MD04")',
    "height: 220",
    "viewerHostHtml",
    "bindViewerTelemetry",
    "bom_components",
    "where_used",
    "cost_rollup",
    "open_purchase_orders",
    "open_work_orders",
    "open_sales_orders",
    "sap_anomalies",
    "partLink(c.part_id)",
    "partLink(w.parent_part_id)",
  ]) {
    assert.ok(appSrc.includes(marker), `app.js Part 360° drawer missing required wiring '${marker}'`);
  }

  for (const viewRel of [
    "views/ledger.js",
    "views/mrp.js",
    "views/configurator.js",
    "views/sap_atp.js",
    "views/eto_ecm.js",
  ]) {
    const src = fs.readFileSync(path.join(ERP_ROOT, viewRel), "utf8");
    assert.ok(src.includes("partLink("), `${viewRel} must render interactive partLink(partId) buttons`);
  }
});

// 14. Wave 12 Visual Matrix regression assertions (topbar overflow, dark MES contrast, [data-part-360] click, card-header & dense KPI)
await test("Wave 12: Desktop/tablet topbar overflow guards, compact entity options, dark MES button contrast, [data-part-360] getAttribute handler, and aligned card-header/KPI", async () => {
  const css = fs.readFileSync(path.join(ERP_ROOT, "styles.css"), "utf8");
  const appSrc = fs.readFileSync(path.join(ERP_ROOT, "app.js"), "utf8");
  const ledgerSrc = fs.readFileSync(path.join(ERP_ROOT, "views/ledger.js"), "utf8");
  const financeSrc = fs.readFileSync(path.join(ERP_ROOT, "views/finance.js"), "utf8");

  // 1. Zero horizontal shell overflow + compact topbar widths across 1280/1440/820
  assert.match(css, /html,\s*body\s*\{[\s\S]*?overflow-x:\s*hidden/, "html, body must set overflow-x: hidden");
  assert.match(css, /\.erp-shell\s*\{[\s\S]*?max-width:\s*100vw[\s\S]*?overflow-x:\s*hidden/, ".erp-shell must clamp to 100vw with overflow-x: hidden");
  assert.match(css, /#palette-trigger\s*\{[\s\S]*?max-width:\s*155px/, "#palette-trigger must clamp to max-width: 155px");
  assert.ok(appSrc.includes('getElementById("overview-entity-slot")?.append(eventFilter)'));
  assert.match(css, /#access-menu summary strong\s*\{[^}]*text-overflow:\s*ellipsis/);
  assert.match(css, /@media\s*\(max-width:\s*720px\)[\s\S]*?\.palette-trigger-text[^}]*display:\s*none/);
  assert.match(css, /@media\s*\(max-width:\s*530px\)[\s\S]*?\.brand-mark\s*\{\s*display:\s*none/);
  assert.match(appSrc, /const label = \[code, ccy \? `\$\{ccy\}`|const label = \[code, ccy \? `\(\$\{ccy\}\)`/, "populateEntitySelector must format compact code + currency option text");
  assert.ok(appSrc.includes('title="${esc(c.title)}"'), "populateEntitySelector must place full legal name in option title");

  // 2. Dark Mode MES Complete button crisp emerald contrast (#0d7a4f bg / #ffffff fg / #10915e hover)
  assert.match(css, /\[data-theme="dark"\]\s+\.btn-pass[\s\S]*?background:\s*#0d7a4f[\s\S]*?color:\s*#ffffff/i, "Dark mode .btn-pass / .kiosk-btn-pass must use #0d7a4f background + #ffffff text");
  assert.match(css, /\[data-theme="dark"\]\s+\.kiosk-btn-pass:hover:not\(:disabled\)[\s\S]*?background:\s*#10915e/i, "Dark mode MES Complete hover must use #10915e");
  assert.ok(css.includes('[data-theme="dark"] .kiosk-btn-complete') && css.includes('[data-theme="dark"] .mes-btn-complete'), "Dark mode contrast rules must cover .kiosk-btn-complete and .mes-btn-complete");

  // 3. [data-part-360] global handler reads attribute safely (HTML dataset maps `-3` to `part-360`, not `part360`)
  assert.ok(appSrc.includes('el.getAttribute?.("data-part-360")'), "app.js [data-part-360] handler must read via getAttribute('data-part-360')");
  assert.ok(appSrc.includes('ev.stopPropagation?.()'), "app.js [data-part-360] capture handler must stop propagation before enclosing row handlers");
  assert.ok(ledgerSrc.includes('closest?.("[data-part-360]")'), "ledger.js row click handlers must ignore [data-part-360] clicks");

  // 4. Overview plant card .card-header nowrap alignment + ledger .card-toolbar + ACDOCA "GL Balance Proof" label
  assert.match(css, /\.card-header\s*\{[\s\S]*?flex-wrap:\s*nowrap;[\s\S]*?align-items:\s*flex-start;[\s\S]*?gap:\s*8px;/, ".card-header must prevent right-side badge wrapping");
  assert.match(css, /\.card-header\s*>\s*:first-child\s*\{[\s\S]*?min-width:\s*0;/, ".card-header left title wrapper must have min-width: 0");
  assert.match(css, /\.card-header\s*>\s*:not\(:first-child\)\s*\{[\s\S]*?flex-shrink:\s*0;/, ".card-header right-side badges/actions must have flex-shrink: 0");
  assert.ok(ledgerSrc.includes('<div class="card-toolbar">'), "ledger.js bucket filter chips must use .card-toolbar");
  assert.ok(financeSrc.includes('label: "GL Balance Proof"') && !financeSrc.includes('label: "Double-Entry Proof"'), "finance.js ACDOCA 4th KPI label must be 'GL Balance Proof'");
});

// 15. Behavioral tests: Negative status badges (zero false-positive pass badges) & per-currency ACDOCA totals respecting filter/page scope
await test("Behavioral: statusTone never classifies negative statuses (invalid, unbalanced, unreconciled, decommissioned, etc.) as pass, and live views render badge-danger", async () => {
  const ui = await import(pathToFileURL(path.join(ERP_ROOT, "lib/ui.js")).href);
  const { renderField } = await import(pathToFileURL(path.join(ERP_ROOT, "views/field.js")).href);
  const { renderWmsPm } = await import(pathToFileURL(path.join(ERP_ROOT, "views/wms_pm.js")).href);

  // Every negative status MUST map to danger (never false-positive pass)
  for (const neg of [
    "invalid",
    "INVALID",
    "invalid_constraints",
    "InvalidConstraints",
    "not valid",
    "not_valid",
    "unbalanced",
    "UNBALANCED",
    "imbalanced",
    "not balanced",
    "unreconciled",
    "UNRECONCILED",
    "not reconciled",
    "decommissioned",
    "DECOMMISSIONED",
    "Decommissioned",
    "out_of_service",
    "OutOfService",
    "non_interchangeable",
    "NonInterchangeable",
    "unverified",
    "unapproved",
    "incomplete",
    "broken",
    "revoked",
    "not_ok",
    "failed",
    "overdue",
  ]) {
    assert.equal(ui.statusTone(neg), "danger", `statusTone(${JSON.stringify(neg)}) must be 'danger', got '${ui.statusTone(neg)}'`);
  }

  // Positive, warning, and info statuses must stay accurate without substring collisions (e.g. 'red' inside 'engineered'/'deferred')
  for (const [label, expected] of [
    ["valid", "pass"],
    ["balanced", "pass"],
    ["reconciled", "pass"],
    ["commissioned", "pass"],
    ["in_service", "pass"],
    ["InService", "pass"],
    ["closed", "pass"],
    ["verified", "pass"],
    ["partially_received", "warn"],
    ["PartiallyReceived", "warn"],
    ["pending_approval", "warn"],
    ["soft_closed", "warn"],
    ["deferred", "warn"],
    ["engineered", "info"],
    ["ordered", "info"],
    ["open", "info"],
  ]) {
    assert.equal(ui.statusTone(label), expected, `statusTone(${JSON.stringify(label)}) must be '${expected}', got '${ui.statusTone(label)}'`);
  }

  // Live DOM proof: decommissioned Field Asset renders badge-danger (never badge-pass)
  const fieldStage = makeStageStub();
  await renderField(
    fieldStage,
    makeCtxStub({
      ...serverShapedApi,
      fieldAssets: async () => ({
        assets: [
          {
            serial_no: "SN-OLD-01",
            part_id: "VT-MCR-200",
            revision: "A",
            status: "Decommissioned",
            customer: "Retired Plant",
            location: "US-01",
            shipped_at: "2024-01-10",
            as_built_components: [],
            service_records: [],
          },
        ],
      }),
    }),
    () => false,
  );
  assert.match(fieldStage.allRenderedHtml, /badge-danger[^>]*>Decommissioned</i, "Decommissioned field asset must render badge-danger");
  assert.doesNotMatch(fieldStage.allRenderedHtml, /badge-pass[^>]*>Decommissioned</i, "Decommissioned field asset must never render badge-pass");

  // Live DOM proof: decommissioned Plant Maintenance equipment renders badge-danger (never badge-pass)
  const pmStage = makeInteractiveStageStub();
  await renderWmsPm(
    pmStage,
    makeCtxStub({
      ...serverShapedApi,
      wmsOverview: async () => ({ bins: [], waves: [], handling_units: [], summary: {} }),
      maintenanceOverview: async () => ({
        equipment: [
          {
            equipment_id: "EQ-RET-01",
            name: "Retired Press #1",
            company: "US01",
            plant: "US-01",
            status: "decommissioned",
            criticality: "low",
            meter_hours: "12000",
            open_orders: 0,
            overdue_orders: 0,
          },
        ],
        plans: [],
        orders: [],
        summary: { equipment_count: 1, overdue_count: 0 },
      }),
    }),
    () => false,
  );
  await pmStage.getBtn("[data-wmspm-tab]", { wmspmTab: "pm" }).trigger("click");
  await new Promise((r) => setTimeout(r, 10));
  assert.match(pmStage.innerHTML, /badge-danger[^>]*>Decommissioned</i, "Decommissioned PM equipment must render badge-danger");
  assert.doesNotMatch(pmStage.innerHTML, /badge-pass[^>]*>Decommissioned</i, "Decommissioned PM equipment must never render badge-pass");
});

await test("Behavioral: ACDOCA Universal Journal displays EUR, MXN, USD separately (never mixed sum) and respects filter & page scope", async () => {
  const { renderFinance, computeJournalCurrencyTotals } = await import(pathToFileURL(path.join(ERP_ROOT, "views/finance.js")).href);

  const mixedEntries = [
    {
      id: "JE-US-01",
      company: "US01",
      functional_currency: "USD",
      posting_date: "2027-01-05",
      period: "2027-01",
      doc_type: "SA",
      total_debit: "100.00",
      total_credit: "100.00",
      balanced: true,
      lines: [
        { account: "5300", functional_debit: "100.00", functional_credit: "0.00", functional_currency: "USD", currency: "USD" },
        { account: "1100", functional_debit: "0.00", functional_credit: "100.00", functional_currency: "USD", currency: "USD" },
      ],
    },
    {
      id: "JE-DE-01",
      company: "DE01",
      functional_currency: "EUR",
      posting_date: "2027-01-06",
      period: "2027-01",
      doc_type: "WE",
      total_debit: "200.00",
      total_credit: "200.00",
      balanced: true,
      lines: [
        { account: "1300", functional_debit: "200.00", functional_credit: "0.00", functional_currency: "EUR", currency: "EUR" },
        { account: "2110", functional_debit: "0.00", functional_credit: "200.00", functional_currency: "EUR", currency: "EUR" },
      ],
    },
    {
      id: "JE-MX-01",
      company: "MX01",
      functional_currency: "MXN",
      posting_date: "2027-01-07",
      period: "2027-01",
      doc_type: "KR",
      total_debit: "5000.00",
      total_credit: "5000.00",
      balanced: true,
      lines: [
        { account: "2110", functional_debit: "5000.00", functional_credit: "0.00", functional_currency: "MXN", currency: "MXN" },
        { account: "2100", functional_debit: "0.00", functional_credit: "5000.00", functional_currency: "MXN", currency: "MXN" },
      ],
    },
  ];

  // 1. Unit proof: all-entity mixed currencies produce 3 isolated currency totals (never 5300.00)
  const mixedSummary = {
    entry_count: 3,
    returned_count: 3,
    truncated: false,
    line_count: 6,
    total_debit: null,
    total_credit: null,
    totals_by_currency: {
      EUR: { total_debit: "200.00", total_credit: "200.00", balanced: true },
      MXN: { total_debit: "5000.00", total_credit: "5000.00", balanced: true },
      USD: { total_debit: "100.00", total_credit: "100.00", balanced: true },
    },
    distinct_accounts: 5,
    balanced: true,
  };
  const computed = computeJournalCurrencyTotals(mixedEntries, mixedSummary);
  assert.deepEqual(
    computed.pageTotals.map((t) => [t.currency, t.total_debit, t.total_credit]),
    [
      ["EUR", "200.00", "200.00"],
      ["MXN", "5000.00", "5000.00"],
      ["USD", "100.00", "100.00"],
    ],
  );

  // 2. Live DOM proof: all-entity view shows EUR, MXN, USD separately and NEVER renders combined sum 5,300.00 / 5300.00
  const allStage = makeInteractiveStageStub();
  await renderFinance(
    allStage,
    makeCtxStub({
      ...serverShapedApi,
      financeJournal: async () => ({ entries: mixedEntries, summary: mixedSummary }),
    }),
    () => false,
  );
  await allStage.getBtn("[data-fin-top-tab]", { finTopTab: "journal" }).trigger("click");
  await new Promise((r) => setTimeout(r, 15));
  assert.ok(allStage.innerHTML.includes('data-total-scope="page" data-currency="EUR"'), "All-entity footer must include EUR subtotal row");
  assert.ok(allStage.innerHTML.includes('data-total-scope="page" data-currency="MXN"'), "All-entity footer must include MXN subtotal row");
  assert.ok(allStage.innerHTML.includes('data-total-scope="page" data-currency="USD"'), "All-entity footer must include USD subtotal row");
  assert.ok(allStage.innerHTML.includes('data-multicurrency-kpi="total_debit"'), "KPI card must stack currencies separately");
  assert.ok(!allStage.innerHTML.includes("5,300.00") && !allStage.innerHTML.includes("5300.00"), "All-entity view must NEVER sum EUR + MXN + USD into 5,300.00");

  // 3. Filter + Page Scope proof: truncated page (2 visible entries out of 5 matched) shows exact visible page totals AND separate filtered-scope totals
  const pagedStage = makeInteractiveStageStub();
  const pagedEntries = mixedEntries.slice(0, 2); // Only USD $100 + EUR €200 on visible page
  const pagedSummary = {
    entry_count: 5,
    returned_count: 2,
    truncated: true,
    line_count: 10,
    total_debit: null,
    total_credit: null,
    totals_by_currency: {
      EUR: { total_debit: "900.00", total_credit: "900.00", balanced: true },
      MXN: { total_debit: "5000.00", total_credit: "5000.00", balanced: true },
      USD: { total_debit: "450.00", total_credit: "450.00", balanced: true },
    },
    distinct_accounts: 5,
    balanced: true,
  };
  await renderFinance(
    pagedStage,
    makeCtxStub({
      ...serverShapedApi,
      financeJournal: async () => ({ entries: pagedEntries, summary: pagedSummary }),
    }),
    () => false,
  );
  await pagedStage.getBtn("[data-fin-top-tab]", { finTopTab: "journal" }).trigger("click");
  await new Promise((r) => setTimeout(r, 15));
  assert.ok(pagedStage.innerHTML.includes("Visible Page Totals (2 of 5 matched) · EUR"), "Paginated footer must show visible page EUR total");
  assert.ok(pagedStage.innerHTML.includes("Visible Page Totals (2 of 5 matched) · USD"), "Paginated footer must show visible page USD total");
  assert.ok(!pagedStage.innerHTML.includes('data-total-scope="page" data-currency="MXN"'), "MXN not on visible page must not appear in page-scope rows");
  assert.ok(pagedStage.innerHTML.includes('data-total-scope="filtered" data-currency="MXN"'), "MXN from full filtered query appears explicitly in filtered-scope row");
  assert.ok(pagedStage.innerHTML.includes("€200.00") && pagedStage.innerHTML.includes("€900.00"), "Page (€200) and filtered (€900) EUR totals must both be exact and distinct");
  assert.ok(!pagedStage.innerHTML.includes("6,350.00") && !pagedStage.innerHTML.includes("300.00"), "Paginated multi-currency view must never combine EUR+USD (300) or EUR+MXN+USD (6350)");

  // 4. Single-company filter proof: filtering to US01 shows USD only
  const usOnlyStage = makeInteractiveStageStub();
  await renderFinance(
    usOnlyStage,
    {
      ...makeCtxStub({
        ...serverShapedApi,
        financeJournal: async () => ({
          entries: [mixedEntries[0]],
          summary: {
            entry_count: 1,
            returned_count: 1,
            truncated: false,
            line_count: 2,
            total_debit: "100.00",
            total_credit: "100.00",
            totals_by_currency: { USD: { total_debit: "100.00", total_credit: "100.00", balanced: true } },
            distinct_accounts: 2,
            balanced: true,
          },
        }),
      }),
      entity: "US01",
    },
    () => false,
  );
  await usOnlyStage.getBtn("[data-fin-top-tab]", { finTopTab: "journal" }).trigger("click");
  await new Promise((r) => setTimeout(r, 15));
  assert.ok(usOnlyStage.innerHTML.includes('data-total-scope="page" data-currency="USD"'), "Filtered US01 view must show USD total");
  assert.ok(!usOnlyStage.innerHTML.includes('data-currency="EUR"') && !usOnlyStage.innerHTML.includes('data-currency="MXN"'), "Filtered US01 view must exclude EUR and MXN");
});

await test("Behavioral (RT3-P1-5): statusTone structural negation guard blocks all negated/privative false-positive pass badges", async () => {
  const ui = await import(pathToFileURL(path.join(ERP_ROOT, "lib/ui.js")).href);

  for (const neg of [
    "not_compliant",
    "NotCompliant",
    "non_valid",
    "in-valid",
    "non_balanced",
    "un-balanced",
    "non_reconciled",
    "un-reconciled",
    "de-commissioned",
    "not_commissioned",
    "non_operational",
    "not_in_service",
    "not_passed",
    "0 passed",
    "not_complete",
    "mis-matched",
    "does_not_fit",
    "no_fit",
    "interference_fit",
    "non_ok",
    "un-approved",
    "dis_approved",
    "un-verified",
    "not_healthy",
    "not_received",
    "not_shipped",
    "SafetyStockBreach",
    "safety_stock_breach",
    "failed_to_ship",
    "cannot_verify",
    "did_not_pass",
    "never_approved",
    "zero_passed",
  ]) {
    assert.equal(ui.statusTone(neg), "danger", `statusTone(${JSON.stringify(neg)}) must be 'danger', got '${ui.statusTone(neg)}'`);
  }

  for (const [label, expected] of [
    ["partially_shipped", "warn"],
    ["PartiallyShipped", "warn"],
    ["partially_received", "warn"],
    ["PartiallyReceived", "warn"],
    ["under_repair", "warn"],
    ["UnderRepair", "warn"],
    ["not_closed", "warn"],
    ["unclosed", "warn"],
    ["soft_closed", "warn"],
    ["unrestricted", "neutral"],
    ["Unrestricted", "neutral"],
    ["unlocked", "pass"],
    ["Unlocked", "pass"],
    ["compliant", "pass"],
    ["operational", "pass"],
    ["4 passed", "pass"],
  ]) {
    assert.equal(ui.statusTone(label), expected, `statusTone(${JSON.stringify(label)}) must be '${expected}', got '${ui.statusTone(label)}'`);
  }
});

await test("Behavioral (RT1-P1-3): FAGL_FCV view renders Incomplete (FX Missing) & warning banner for null FX totals (never +$0.00 USD)", async () => {
  const { renderFinance } = await import(pathToFileURL(path.join(ERP_ROOT, "views/finance.js")).href);

  const stage = makeInteractiveStageStub();
  await renderFinance(
    stage,
    makeCtxStub({
      ...serverShapedApi,
      financePeriods: async () => ({
        fiscal_year: 2026,
        as_of: "2026-12-31",
        next_open_period: "2027-01",
        period_columns: ["2026-12", "2027-01"],
        companies: [
          { company: "DE01", legal_name: "VoltTrack GmbH", functional_currency: "EUR", closed_count: 1, open_count: 1, periods: [] },
          { company: "JP01", legal_name: "VoltTrack KK", functional_currency: "JPY", closed_count: 1, open_count: 1, periods: [] },
        ],
        fx_revaluation_preview: {
          non_mutating: true,
          as_of: "2026-12-31",
          reporting_currency: "USD",
          cta_account: "3200",
          unrealized_fx_account: "6110",
          entities: [
            {
              company: "DE01",
              legal_name: "VoltTrack GmbH",
              functional_currency: "EUR",
              book_balance_local: "10000.00",
              average_fx_rate: "1.100000",
              closing_fx_rate: "1.120000",
              book_usd: "11000.00",
              revalued_usd: "11200.00",
              unrealized_delta_usd: "200.00",
              cta_adjustment_3200: "200.00",
              open_foreign_unrealized_6110: "0.00",
              fx_rate_missing: false,
            },
            {
              company: "JP01",
              legal_name: "VoltTrack KK",
              functional_currency: "JPY",
              book_balance_local: "150000",
              average_fx_rate: null,
              closing_fx_rate: null,
              book_usd: null,
              revalued_usd: null,
              unrealized_delta_usd: null,
              cta_adjustment_3200: null,
              open_foreign_unrealized_6110: "0",
              fx_rate_missing: true,
            },
          ],
          open_foreign_items: [],
          total_cta_delta_usd: null,
          total_unrealized_fx_6110: null,
          total_unrealized_fx_6110_by_currency: {},
          missing_fx_rates: ["JPY->USD"],
        },
      }),
    }),
    () => false,
  );
  await stage.getBtn("[data-fin-top-tab]", { finTopTab: "periods" }).trigger("click");
  await new Promise((r) => setTimeout(r, 15));

  assert.ok(stage.innerHTML.includes("Incomplete (FX Missing)"), "Null FX totals must display 'Incomplete (FX Missing)'");
  assert.ok(stage.innerHTML.includes("JPY-&gt;USD") || stage.innerHTML.includes("JPY->USD"), "Missing FX rate warning banner must list 'JPY->USD'");
  assert.ok(stage.innerHTML.includes("banner-warn"), "Missing FX rates must render a warning banner");
  assert.ok(!stage.innerHTML.includes("+$0.00 USD"), "Null FX totals must NEVER fabricate '+$0.00 USD'");
  assert.ok(stage.innerHTML.includes("+$200.00 USD"), "Healthy DE01 entity CTA must still render alongside missing JP01");
});

await test("Behavioral (RT3-P1-5/P1-6 & RT1-P1-2): statusTone contractions/zero-counts/danger tokens, OB52 P13 lock, null 6110 entity & by-currency FX missing, and field.js engineering-hold badge", async () => {
  const ui = await import(pathToFileURL(path.join(ERP_ROOT, "lib/ui.js")).href);
  const { renderFinance, computeJournalCurrencyTotals } = await import(pathToFileURL(path.join(ERP_ROOT, "views/finance.js")).href);
  const { renderField } = await import(pathToFileURL(path.join(ERP_ROOT, "views/field.js")).href);

  // 1. statusTone Pass 3 negative / danger / contraction / zero-count cases
  for (const neg of [
    "0/5 passed",
    "0% compliant",
    "0.0% compliant",
    "not/ok",
    "valid: false",
    "doesn't fit",
    "can't verify",
    "didn't pass",
    "isn't valid",
    "aren't balanced",
    "wasn't approved",
    "weren't received",
    "won't fit",
    "false",
    "fails",
    "failing",
    "unable",
    "denied",
    "refused",
    "void",
    "voided",
    "aborted",
    "halted",
    "fault",
    "faulty",
    "damaged",
    "defective",
    "quarantined",
    "disqualified",
    "invalidated",
    "malformed",
    "corrupt",
    "corrupted",
  ]) {
    assert.equal(ui.statusTone(neg), "danger", `statusTone(${JSON.stringify(neg)}) must be 'danger', got '${ui.statusTone(neg)}'`);
  }

  // Preserved positive / warning cases (no false positives from version numbers, decimals, or 10/100)
  for (const [label, expected] of [
    ["CFDI 4.0 valid", "pass"],
    ["0.5 mm fit", "pass"],
    ["10/10 passed", "pass"],
    ["100% compliant", "pass"],
    ["quarantine", "warn"],
  ]) {
    assert.equal(ui.statusTone(label), expected, `statusTone(${JSON.stringify(label)}) must be '${expected}', got '${ui.statusTone(label)}'`);
  }

  // 2. finance.js: OB52 P13 lock, null entity open_foreign_unrealized_6110, null by-currency entry + Missing FX meta, 2026-13 period choice, VND 0-minor-unit formatting
  const financeSrc = fs.readFileSync(path.join(ERP_ROOT, "views/finance.js"), "utf8");
  assert.ok(financeSrc.includes('"2026-13"'), "finance.js PERIOD_CHOICES must include '2026-13'");
  const vndTotals = computeJournalCurrencyTotals(
    [
      {
        id: "JE-VN-01",
        company: "VN01",
        functional_currency: "VND",
        balanced: true,
        lines: [
          { account: "1100", functional_debit: "25000", functional_credit: "0", functional_currency: "VND" },
          { account: "4000", functional_debit: "0", functional_credit: "25000", functional_currency: "VND" },
        ],
      },
    ],
    {},
  );
  assert.equal(vndTotals.pageTotals[0].total_debit, "25000", "VND must use 0 minor units");

  const periodsStage = makeInteractiveStageStub();
  await renderFinance(
    periodsStage,
    makeCtxStub({
      ...serverShapedApi,
      financePeriods: async () => ({
        fiscal_year: 2026,
        as_of: "2026-12-31",
        next_open_period: "2027-01",
        period_columns: ["2026-12", "2026-13", "2027-01"],
        companies: [
          {
            company: "US01",
            legal_name: "VoltTrack US Inc.",
            functional_currency: "USD",
            closed_count: 1,
            open_count: 1,
            periods: [
              { period: "2026-12", status: "open", locked_by_period_13: true, posting_allowed: false, journal_count: 2, total_debit: "100.00", total_credit: "100.00" },
              { period: "2026-13", status: "closed", posting_allowed: false, journal_count: 1, total_debit: "50.00", total_credit: "50.00" },
              { period: "2027-01", status: "open", posting_allowed: true, journal_count: 0, total_debit: "0.00", total_credit: "0.00" },
            ],
          },
        ],
        fx_revaluation_preview: {
          non_mutating: true,
          as_of: "2026-12-31",
          reporting_currency: "USD",
          cta_account: "3200",
          unrealized_fx_account: "6110",
          entities: [
            {
              company: "DE01",
              legal_name: "VoltTrack GmbH",
              functional_currency: "EUR",
              book_balance_local: "10000.00",
              average_fx_rate: "1.100000",
              closing_fx_rate: "1.120000",
              book_usd: "11000.00",
              revalued_usd: "11200.00",
              unrealized_delta_usd: "200.00",
              cta_adjustment_3200: "200.00",
              open_foreign_unrealized_6110: "120.00",
              open_foreign_fx_missing: false,
            },
            {
              company: "JP01",
              legal_name: "VoltTrack KK",
              functional_currency: "JPY",
              book_balance_local: "150000",
              average_fx_rate: "0.006500",
              closing_fx_rate: "0.006600",
              book_usd: "975.00",
              revalued_usd: "990.00",
              unrealized_delta_usd: "15.00",
              cta_adjustment_3200: "15.00",
              open_foreign_unrealized_6110: null,
              open_foreign_fx_missing: true,
            },
          ],
          open_foreign_items: [
            {
              company: "DE01",
              subledger: "ar",
              invoice_id: "INV-DE-FX-1",
              control_account: "1200",
              open_foreign_amount: "1000.00",
              foreign_currency: "USD",
              book_functional_amount: "900.00",
              functional_currency: "EUR",
              closing_fx_rate: "0.920000",
              revalued_functional_amount: "920.00",
              unrealized_delta: "20.00",
            },
          ],
          total_cta_delta_usd: "215.00",
          total_unrealized_fx_6110: null,
          total_unrealized_fx_6110_by_currency: { EUR: "120.00", JPY: null },
          missing_fx_rates: ["JPY->USD"],
        },
      }),
    }),
    () => false,
  );
  await periodsStage.getBtn("[data-fin-top-tab]", { finTopTab: "periods" }).trigger("click");
  await new Promise((r) => setTimeout(r, 15));

  assert.match(periodsStage.innerHTML, /ob52-pill ob52-closed">Locked \(P13\)</, "Period locked by P13 must render ob52-closed 'Locked (P13)', never green Open");
  assert.ok(periodsStage.innerHTML.includes("JPY: FX Missing"), "Null entry in total_unrealized_fx_6110_by_currency must render 'JPY: FX Missing'");
  assert.ok(periodsStage.innerHTML.includes("Missing FX: JPY-&gt;USD") || periodsStage.innerHTML.includes("Missing FX: JPY->USD"), "KPI meta must always surface Missing FX rates when fx6110Missing");
  assert.match(periodsStage.innerHTML, /JP01[\s\S]*?badge-warn[^>]*>Incomplete \(FX Missing\)</, "Null entity open_foreign_unrealized_6110 must render warning badge 'Incomplete (FX Missing)'");

  // 3. field.js: Engineering-hold quote must NEVER render "Drop-In Fit" badge
  const baseAsset = {
    serial_no: "VT-MCR-2014-0042",
    part_id: "VT-MCR-600",
    description: "Motorized Cable Reel",
    status: "in_service",
    ship_date: "2014-03-15",
    mesh_url: "/cad/vt-mcr-600.mesh",
    as_built_bom: [
      { part_id: "VT-BRKT-OLD", description: "Legacy Bracket", revision: "A", is_wear_part: true, solid_names: ["mounting_bracket"] },
    ],
    service_history: [],
    certificates: [],
  };

  const holdStage = makeStageStub();
  await renderField(
    holdStage,
    makeCtxStub({
      ...serverShapedApi,
      fieldAssets: async () => ({ assets: [baseAsset] }),
      fieldPickSpare: async () => ({
        picked_input: "mounting_bracket",
        as_built_part: "VT-BRKT-OLD",
        resolved_part: "VT-BRKT-REV3",
        supersession_chain: [{ eco_id: "ECO-2024-99", effective_date: "2024-05-01", new_part: "VT-BRKT-REV3", interchangeability: "non_interchangeable" }],
        required_adapter_kits: [],
        requires_engineering_review: true,
        compatibility_summary: "Non-interchangeable mounting geometry; engineering review required.",
        quote: { currency: "USD", lines: [], total: "0.00" },
      }),
    }),
    () => false,
  );
  assert.ok(holdStage.allRenderedHtml.includes("Engineering Review Required"), "Engineering-hold quote must display Engineering Review Required badge");
  assert.ok(!holdStage.allRenderedHtml.includes("Drop-In Fit"), "Engineering-hold quote must NEVER display 'Drop-In Fit'");

  const dropInStage = makeStageStub();
  await renderField(
    dropInStage,
    makeCtxStub({
      ...serverShapedApi,
      fieldAssets: async () => ({ assets: [baseAsset] }),
      fieldPickSpare: async () => ({
        picked_input: "mounting_bracket",
        as_built_part: "VT-BRKT-OLD",
        resolved_part: "VT-BRKT-REV2",
        supersession_chain: [],
        required_adapter_kits: [],
        requires_engineering_review: false,
        compatibility_summary: "Direct drop-in replacement.",
        quote: { currency: "USD", lines: [], total: "125.00" },
      }),
    }),
    () => false,
  );
  assert.ok(dropInStage.allRenderedHtml.includes("Drop-In Fit"), "Compatible non-hold quote with zero adapter kits should display 'Drop-In Fit'");
});

await test("Wave 1 polish: viewer Frame button, SAP T-code toast check, palette hygiene, balanced CSS, and scrubbed hardware ledger paths", async () => {
  const viewerSrc = fs.readFileSync(path.resolve(ERP_ROOT, "../viewer/bomcad-viewer.js"), "utf8");
  assert.match(viewerSrc, /<button data-act="fit" title="Frame everything \(F\)">Frame<\/button>/, "Viewer framing button must be labeled Frame while keeping data-act=fit and (F)");

  const appSrc = fs.readFileSync(path.join(ERP_ROOT, "app.js"), "utf8");
  assert.ok(appSrc.includes("if (item?.isSapTcode)"), "app.js must check item?.isSapTcode for SAP T-code toasts");
  assert.ok(!appSrc.includes('item?.category === "SAP T-Codes"'), "app.js must not keep dead SAP T-Codes category check");

  const palSrc = fs.readFileSync(path.join(ERP_ROOT, "lib/palette.js"), "utf8");
  assert.doesNotMatch(palSrc, /homesodamachine|\bhsm\b/i, "palette.js must not contain private HSM keywords");
  assert.ok(palSrc.includes("allowed.length"), "palette.js must display allowed.length when filtering commands");

  for (const cssFile of ["engineering.css", "mobile.css", "books.css"]) {
    const css = fs.readFileSync(path.join(ERP_ROOT, cssFile), "utf8");
    const opens = (css.match(/\{/g) || []).length;
    const closes = (css.match(/\}/g) || []).length;
    assert.equal(opens, closes, `Unbalanced CSS braces in ${cssFile}: ${opens} '{' vs ${closes} '}'`);
  }

  // Ledger & Overview never render private brand labels or raw host filesystem paths
  const { renderLedger } = await import(pathToFileURL(path.join(ERP_ROOT, "views/ledger.js")).href);
  const ledgerStage = makeStageStub();
  await renderLedger(
    ledgerStage,
    makeCtxStub({
      ...serverShapedApi,
      homesodamachine: async () => ({
        available: true,
        hsm_root: "/var/private/hardware-ledger",
        parts_total: 12,
        purchase_spend_computed: "100.00",
        purchase_spend_summary_declared: "100.00",
        purchase_spend_delta: "0.00",
        bom_is_acyclic: true,
        discrepancies: [],
      }),
    }),
    () => false,
  );
  assert.ok(ledgerStage.allRenderedHtml.includes("Hardware ledger reconciliation"), "ledger.js must use neutral Hardware ledger heading");
  assert.doesNotMatch(ledgerStage.allRenderedHtml, /homesodamachine|\/var\/private\/hardware-ledger/i, "ledger.js must never render private brand or raw hsm_root paths");

  const { renderOverview } = await import(pathToFileURL(path.join(ERP_ROOT, "views/overview.js")).href);
  const drawerCaptures = [];
  const ovStage = makeInteractiveStageStub();
  const ovCleanup = await renderOverview(
    ovStage,
    {
      ...makeCtxStub({
        ...serverShapedApi,
        overview: async () => ({
          ...(await serverShapedApi.overview()),
          homesodamachine: {
            available: true,
            path: "/var/private/hardware-ledger",
            hsm_root: "/var/private/hardware-ledger",
            is_clean: true,
            parts_total: 12,
            purchase_spend: { amount: "100.00", currency: "USD" },
            events_ingested: 20,
          },
        }),
      }),
      openCodeDrawer: (opts) => drawerCaptures.push(opts),
    },
    () => false,
  );
  assert.doesNotMatch(ovStage.innerHTML, /homesodamachine|\/var\/private\/hardware-ledger/i, "overview.js must never render raw host paths");
  await ovStage.querySelector("#ov-hsm-inspect").trigger("click");
  assert.equal(drawerCaptures.length, 1, "overview.js Hardware ledger JSON inspect should open code drawer");
  assert.equal(drawerCaptures[0].subtitle, "Read-only reconciliation report", "overview.js inspect drawer must never show raw host path as subtitle");
  assert.doesNotMatch(drawerCaptures[0].content, /\/var\/private\/hardware-ledger|hsm_root/i, "overview.js inspect JSON must omit raw host paths");
  if (typeof ovCleanup === "function") ovCleanup();
});

console.log(`\nSummary: ${passed} passed, ${failed} failed.`);
if (failed > 0) process.exit(1);
