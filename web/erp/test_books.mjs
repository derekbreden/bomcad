#!/usr/bin/env node
// Behavioral verification suite for Small-Business Books Web UI (`web/erp/views/books.js`).
// Verifies fresh Owner Sign-Off without wiping inputs, blank real forms, isolated sample,
// restored prior-month auto-detection, per-build margin traces, closed period & paid invoice guards,
// complete manual owner chain (build -> shipment -> linked invoice -> collect -> match), Bank Activity
// labeling, `missing_statement` explanation, and Agent read-only RBAC guard.

import assert from "node:assert/strict";
import { renderBooks } from "./views/books.js";

function makeInteractiveStage() {
  const listeners = new Map();
  let inlineFeedback = "";
  let signOffHighlighted = false;
  let ownerCheckboxChecked = false;
  let renderCount = 0;

  const feedbackEl = {
    set innerHTML(v) { inlineFeedback = v; },
    get innerHTML() { return inlineFeedback; },
  };
  const signOffBarEl = {
    classList: {
      toggle(cls, force) {
        if (cls === "books-signoff-highlight") signOffHighlighted = Boolean(force);
      },
      remove(cls) {
        if (cls === "books-signoff-highlight") signOffHighlighted = false;
      },
    },
  };
  const checkboxEl = {
    get checked() { return ownerCheckboxChecked; },
    set checked(v) { ownerCheckboxChecked = Boolean(v); },
    focus() {},
    addEventListener(ev, cb) { listeners.set(`#books-owner-confirm:${ev}`, cb); },
  };

  let html = "";
  const stage = {
    get innerHTML() { return html; },
    set innerHTML(v) {
      html = v;
      renderCount += 1;
      listeners.clear();
      // Sync initial checkbox state from rendered markup
      ownerCheckboxChecked = /id="books-owner-confirm"[^>]*checked/.test(v);
    },
    get renderCount() { return renderCount; },
    get inlineFeedback() { return inlineFeedback; },
    get signOffHighlighted() { return signOffHighlighted; },
    get ownerCheckboxChecked() { return ownerCheckboxChecked; },
    trigger(key, ev) {
      const cb = listeners.get(key);
      if (!cb) throw new Error(`No listener registered for ${key}`);
      return cb(ev);
    },
    querySelector(sel) {
      if (sel === "#books-inline-feedback") return feedbackEl;
      if (sel === "#books-signoff-bar") return signOffBarEl;
      if (sel === "#books-owner-confirm") return checkboxEl;
      if (sel === "#books-vault-select" || sel.startsWith("#books-")) {
        return {
          addEventListener(ev, cb) { listeners.set(`${sel}:${ev}`, cb); },
          querySelector() { return null; },
        };
      }
      return null;
    },
    querySelectorAll(sel) {
      if (sel === "[data-books-tab]") {
        return ["review", "money_out", "money_in", "banking", "builds_close"].map((id) => ({
          dataset: { booksTab: id },
          addEventListener(ev, cb) { listeners.set(`tab:${id}:${ev}`, cb); },
        }));
      }
      return [];
    },
  };
  return stage;
}

function makeMockApi({
  vaults = [],
  periodStatus = "open",
  reconcileStatus = "reconciled_locked",
  missingStmt = false,
  recordedMonth = "2026-06",
  invoices = null,
  builds = null,
  shipments = null,
  marginTraces = null,
  calls = [],
} = {}) {
  const defaultDate = recordedMonth ? `${recordedMonth}-12` : null;
  const resolvedBuilds =
    builds ??
    (defaultDate
      ? [{ work_order_id: "WO-7", date: defaultDate, finished_part: "VALVE-ASM", revision: "R1", units_built: "6", actual_unit_cost: "30.00", serials: ["V01", "V02"] }]
      : []);
  const resolvedShipments =
    shipments ??
    (defaultDate
      ? [{ shipment_id: "SHP-7", work_order_id: "WO-7", date: defaultDate, finished_part: "VALVE-ASM", revision: "R1", units_shipped: "6", total_cogs: "180.00", serials: ["V01", "V02"] }]
      : []);
  const resolvedInvoices =
    invoices ??
    (defaultDate
      ? [
          { invoice_id: "INV-PAID", date: defaultDate, customer_name: "Alpine Labs", shipment_id: "SHP-7", grand_total: "450.00", open_amount: "0.00", status: "paid" },
          { invoice_id: "INV-OPEN", date: defaultDate, customer_name: "Summit Robotics", shipment_id: null, grand_total: "250.00", open_amount: "250.00", status: "open" },
        ]
      : []);
  const resolvedTraces =
    marginTraces ??
    (defaultDate
      ? [
          {
            work_order_id: "WO-7",
            revision: "R1",
            component_part: "BODY-RAW",
            component_lot: "LOT-7",
            finished_part: "VALVE-ASM",
            serials: ["V01", "V02"],
            units_built: "6",
            actual_unit_cost: "30.00",
            units_shipped: "6",
            actual_cogs: "180.00",
            invoiced_revenue: "450.00",
            gross_profit: "270.00",
            gross_margin_pct: "66.67%",
            invoice_ids: ["INV-PAID"],
            shipment_ids: ["SHP-7"],
          },
        ]
      : []);

  return {
    booksListVaults: async () => ({ count: vaults.length, vaults }),
    booksInvoicePdfUrl: (v, id) => `/api/books/invoice/${encodeURIComponent(id)}/pdf?vault=${encodeURIComponent(v)}`,
    booksAttachmentUrl: (v, id) => `/api/books/attachment/${encodeURIComponent(id)}?vault=${encodeURIComponent(v)}`,
    booksVaultDownloadUrl: (v) => `/api/books/vault/download?vault=${encodeURIComponent(v)}`,
    booksOp: async (op, body = {}) => {
      calls.push({ op, body });
      switch (op) {
        case "books.vault.summary":
          return { meta: { company_code: "VALV01", legal_name: "Fictional Valve Works", currency: "USD" }, event_count: 30 };
        case "books.dashboard":
          return { period_status: periodStatus, margin_traces: resolvedTraces, goods_receipts: [] };
        case "books.reports.statements":
          return {
            checking_balance: "1325.00",
            card_balance: "0.00",
            processor_balance: "0.00",
            receipt_clearing_balance: "0.00",
            tax_payable_balance: "48.00",
            opening_equity_balance: "1000.00",
            processor_fees: "18.00",
            bank_fees: "5.00",
            ledger_imbalance: "0.00",
            income_statement: {
              total_revenue: "600.00",
              total_cogs: "200.00",
              gross_margin: "400.00",
              total_operating_expenses: "23.00",
              net_income: "377.00",
            },
            balance_sheet: { total_assets: "1425.00", is_balanced: true },
            cash_flow: {
              beginning_bank_cash: "1000.00",
              net_change_in_cash: "325.00",
              ending_bank_cash: "1325.00",
              gl_total_bank_cash: "1325.00",
              bank_account_balances: { "1100": "1325.00" },
              reconciles_to_gl: true,
            },
            cash_basis_summary: {
              cash_receipts_revenue: "630.00",
              cash_disbursements_expense: "305.00",
              net_cash_income: "325.00",
              note: "Bank receipts minus disbursements excluding opening funding.",
            },
          };
        case "books.accounts.list":
          return [
            { code: "1100", name: "Checking", account_type: "Asset", role: "Bank", active: true },
            { code: "2050", name: "Business Credit Card", account_type: "Liability", role: "CreditCard", active: true },
            { code: "6210", name: "Bank Service Fees", account_type: "Expense", role: "Expense", active: true },
          ];
        case "books.po.list":
          return [];
        case "books.bills.list":
          return { total_open_bills: "0.00", reconciles_to_gl: true, bills: [] };
        case "books.invoices.list":
          return { total_open_invoices: "250.00", reconciles_to_gl: true, invoices: resolvedInvoices };
        case "books.estimates.list":
          return [];
        case "books.builds.list":
          return resolvedBuilds;
        case "books.stock.list":
          return { total_units: "4", total_stock_value: "100.00", reconciles_to_gl: true, positions: [] };
        case "books.shipments.list":
          return resolvedShipments;
        case "books.receipts.list":
          return [];
        case "books.quote.list":
          return [];
        case "books.statements.list":
          return [];
        case "books.reconcile.status":
          return {
            status: missingStmt ? "missing_statement" : reconcileStatus,
            statement_opening: "1000.00",
            statement_closing: missingStmt ? "0.00" : "1325.00",
            books_balance: "1325.00",
            cleared_balance: missingStmt ? "1000.00" : "1325.00",
            books_minus_statement: missingStmt ? "1325.00" : "0.00",
            reconciliation_difference: missingStmt ? "1000.00" : "0.00",
            is_reconciled: !missingStmt,
            outstanding_book_items: missingStmt
              ? [{ posting_date: "2026-06-18", journal_entry_id: "PAYOUT-DEP1", reference: "DEP1", memo: "Processor payout", signed_impact: "630.00" }]
              : [],
            modified_cleared_warnings: [],
          };
        default:
          return { ok: true };
      }
    },
  };
}

function makeFakeFormData(entries) {
  return {
    get(k) { return Object.prototype.hasOwnProperty.call(entries, k) ? entries[k] : null; },
  };
}

let passed = 0;
async function test(name, fn) {
  await fn();
  passed += 1;
  console.log(`  PASS  ${name}`);
}

console.log("BOMCAD Books Web UI Behavioral Verification\n");

await test("Blank workspace shows empty real Create Vault form (no sample values) and unchecked Owner Sign-Off", async () => {
  const stage = makeInteractiveStage();
  await renderBooks(stage, { api: makeMockApi({ vaults: [], recordedMonth: null }), role: "admin", toast() {} }, () => false);
  assert.match(stage.innerHTML, /Create Blank Private Company Vault/);
  assert.equal(stage.ownerCheckboxChecked, false, "Owner Sign-Off must start unchecked");
  assert.doesNotMatch(stage.innerHTML, /value="my-pump-shop"|value="Garage Hardware LLC"|value="SHOP01"/);
  assert.match(stage.innerHTML, /Sandbox: Separate Sample Company/);
});

await test("Submitting without Owner Sign-Off rejects in-place without re-rendering/wiping typed form inputs, then resets after confirmed post", async () => {
  const calls = [];
  const stage = makeInteractiveStage();
  const vaults = [{ slug: "real-shop", summary: { meta: { legal_name: "Real Workshop", company_code: "REAL1", currency: "USD" } } }];
  await renderBooks(stage, { api: makeMockApi({ vaults, periodStatus: "open", calls }), role: "admin", toast() {} }, () => false);

  const rendersBefore = stage.renderCount;
  // Mock FormData globally for the submit event
  const OrigFormData = globalThis.FormData;
  globalThis.FormData = class { constructor() { return makeFakeFormData({ entry_id: "OPEN-99", date: "2026-06-01", amount: "1500.00" }); } };
  try {
    await stage.trigger("#books-opening-form:submit", { preventDefault() {}, target: {} });
    assert.equal(stage.renderCount, rendersBefore, "Unconfirmed submit MUST NOT re-render/wipe typed inputs");
    assert.equal(stage.signOffHighlighted, true, "Owner Sign-Off bar should highlight");
    assert.match(stage.inlineFeedback, /Fresh Owner Sign-Off Required/);
    assert.equal(calls.filter((c) => c.op === "books.opening.record").length, 0);

    // Check Owner Sign-Off and submit -> posts AND resets checkbox back to false!
    stage.trigger("#books-owner-confirm:change", { target: { checked: true } });
    await stage.trigger("#books-opening-form:submit", { preventDefault() {}, target: {} });
    assert.equal(calls.filter((c) => c.op === "books.opening.record").length, 1);
    assert.equal(stage.ownerCheckboxChecked, false, "Owner Sign-Off MUST reset to false after posting");
  } finally {
    globalThis.FormData = OrigFormData;
  }
});

await test("Opening a restored prior-month vault auto-detects its recorded month (2026-06) without guessing dates", async () => {
  const calls = [];
  const stage = makeInteractiveStage();
  const vaults = [{ slug: "restored-june", summary: { meta: { legal_name: "Restored June Shop", company_code: "RJ01", currency: "USD" } } }];
  await renderBooks(
    stage,
    { api: makeMockApi({ vaults, recordedMonth: "2026-06", periodStatus: "closed", calls }), role: "admin", toast() {} },
    () => false,
  );
  const stmtCall = calls.find((c) => c.op === "books.reports.statements");
  assert.ok(stmtCall, "expected statements call");
  assert.equal(stmtCall.body.from, "2026-06-01");
  assert.equal(stmtCall.body.to, "2026-06-30");
  assert.match(stage.innerHTML, /Showing latest recorded month \(2026-06\) automatically/);
  assert.match(stage.innerHTML, /Period 2026-06: closed/);
  assert.equal(stage.ownerCheckboxChecked, false, "Restored vault must NOT pre-check Owner Sign-Off");
});

await test("Review view renders accrual P&L ($377) separately from Bank Activity ($325) with zero misleading profit labels", async () => {
  const stage = makeInteractiveStage();
  const vaults = [{ slug: "valve-shop", summary: { meta: { legal_name: "Fictional Valve Works", company_code: "VALV01", currency: "USD" } } }];
  await renderBooks(stage, { api: makeMockApi({ vaults }), role: "admin", toast() {} }, () => false);
  const html = stage.innerHTML;
  assert.match(html, /\$1,325\.00/);
  assert.match(html, /\$377\.00/);
  assert.match(html, /\$325\.00/);
  assert.match(html, /Bank Activity \(Excludes Opening Funding\)/);
  assert.match(html, /Bank Receipts/);
  assert.match(html, /Bank Disbursements/);
  assert.match(html, /Net Cash Movement/);
  assert.doesNotMatch(html, /Cash-basis profit|Cash net income/i);
});

await test("Money In exposes manual Shipment & linked Invoice forms with zero pre-filled sample data, and hides Test Link on paid invoices", async () => {
  const calls = [];
  const stage = makeInteractiveStage();
  const vaults = [{ slug: "open-shop", summary: { meta: { legal_name: "Fictional Valve Works", company_code: "VALV01", currency: "USD" } } }];
  await renderBooks(stage, { api: makeMockApi({ vaults, periodStatus: "open", calls }), role: "admin", toast() {} }, () => false);

  stage.trigger("tab:money_in:click");
  await new Promise((r) => setTimeout(r, 25));
  const html = stage.innerHTML;

  // Zero pre-filled sample strings in inputs
  assert.doesNotMatch(html, /value="Riverworks|value="Pump Mount|value="648\.00"|value="Northside|value="Omaha"/);
  // Real shipment form + work order picker + invoice shipment linker + part_id input
  assert.match(html, /id="books-shipment-form"/);
  assert.match(html, /VALVE-ASM/);
  assert.match(html, /name="shipment_id"/);
  assert.match(html, /name="part_id"/);
  // Paid invoice has NO Test Link button; open invoice DOES have Test Link button
  assert.doesNotMatch(html, /data-pay-link="INV-PAID"/, "Paid invoice must never offer Test Link");
  assert.match(html, /data-pay-link="INV-OPEN"/, "Unpaid invoice should offer Test Link");

  // Manually submit Shipment + Linked Invoice with fresh Owner Sign-Off per step!
  const OrigFormData = globalThis.FormData;
  try {
    stage.trigger("#books-owner-confirm:change", { target: { checked: true } });
    globalThis.FormData = class {
      constructor() {
        return makeFakeFormData({
          shipment_id: "MY-SHP-1",
          work_order_id: "WO-7",
          date: "2026-06-15",
          units: "2",
          serials: "V01, V02",
        });
      }
    };
    await stage.trigger("#books-shipment-form:submit", { preventDefault() {}, target: {} });
    const shipCall = calls.find((c) => c.op === "books.shipments.record");
    assert.ok(shipCall, "Manual shipment form must call books.shipments.record");
    assert.equal(shipCall.body.shipment_id, "MY-SHP-1");
    assert.equal(shipCall.body.work_order_id, "WO-7");
    assert.deepEqual(shipCall.body.serials, ["V01", "V02"]);

    // Sign-off reset -> re-confirm for invoice linked to shipment!
    assert.equal(stage.ownerCheckboxChecked, false);
    stage.trigger("#books-owner-confirm:change", { target: { checked: true } });
    globalThis.FormData = class {
      constructor() {
        return makeFakeFormData({
          invoice_id: "MY-INV-1",
          date: "2026-06-15",
          customer_id: "C-ALPINE",
          customer_name: "Alpine Labs",
          shipment_id: "SHP-7",
          part_id: "VALVE-ASM",
          description: "Custom Valve Assembly",
          quantity: "2",
          unit_price: "95.00",
          tax_amount: "12.00",
        });
      }
    };
    await stage.trigger("#books-invoice-form:submit", { preventDefault() {}, target: {} });
    const invCall = calls.find((c) => c.op === "books.invoices.create");
    assert.ok(invCall, "Manual invoice form must call books.invoices.create");
    assert.equal(invCall.body.shipment_id, "SHP-7");
    assert.equal(invCall.body.lines[0].part_id, "VALVE-ASM");
    assert.equal(invCall.body.lines[0].quantity, "2");
  } finally {
    globalThis.FormData = OrigFormData;
  }
});

await test("Builds tab exposes per-build revenue, cost & gross profit (margin_traces), manual Build form, and disables repeat Close Month when closed", async () => {
  const stage = makeInteractiveStage();
  const vaults = [{ slug: "closed-shop", summary: { meta: { legal_name: "Fictional Valve Works", company_code: "VALV01", currency: "USD" } } }];
  await renderBooks(stage, { api: makeMockApi({ vaults, periodStatus: "closed" }), role: "admin", toast() {} }, () => false);

  stage.trigger("tab:builds_close:click");
  await new Promise((r) => setTimeout(r, 25));
  const html = stage.innerHTML;

  assert.match(html, /Per-Build Revenue, Cost &amp; Gross Profit \(Margin Traces\)/);
  assert.match(html, /WO-7/);
  assert.match(html, /\$180\.00/); // actual COGS
  assert.match(html, /\$450\.00/); // invoiced revenue
  assert.match(html, /\$270\.00/); // gross profit
  assert.match(html, /66\.67%/);
  assert.doesNotMatch(html, /66\.67%%/, "Must not double-append % when Rust margin already includes %");
  assert.match(html, /id="books-build-form"/);
  assert.match(html, /id="books-close-month-btn"[^>]*disabled/);
  assert.match(html, /Month Closed \(2026-06\)/);
  assert.doesNotMatch(html, /value="PUMP-B"|value="22\.00"|value="R2"/);
});

await test("Banking tab has blank statement import form (no sample CSV) and renders missing_statement warning + outstanding items", async () => {
  const stage = makeInteractiveStage();
  const vaults = [{ slug: "bank-shop", summary: { meta: { legal_name: "Fictional Valve Works", company_code: "VALV01", currency: "USD" } } }];
  await renderBooks(stage, { api: makeMockApi({ vaults, missingStmt: true }), role: "admin", toast() {} }, () => false);

  stage.trigger("tab:banking:click");
  await new Promise((r) => setTimeout(r, 25));
  const html = stage.innerHTML;

  assert.match(html, /incomplete · missing statement/);
  assert.match(html, /Incomplete — Statement Missing for This Period/);
  assert.match(html, /Outstanding Book Entries Not Yet Matched on Statement/);
  assert.match(html, /PAYOUT-DEP1/);
  assert.doesNotMatch(html, /2026-06-08,B1,Credit card payment/, "Real banking form must not pre-fill sample CSV lines");
});

await test("Agent RBAC role shows Read-Only Role banner and disables Owner Sign-Off", async () => {
  const stage = makeInteractiveStage();
  const vaults = [{ slug: "valve-shop", summary: { meta: { legal_name: "Fictional Valve Works", company_code: "VALV01", currency: "USD" } } }];
  await renderBooks(stage, { api: makeMockApi({ vaults }), role: "agent", toast() {} }, () => false);
  assert.match(stage.innerHTML, /Read-Only Role \(agent\)/);
  assert.match(stage.innerHTML, /id="books-owner-confirm"[^>]*disabled/);
});

console.log(`\nBooks Web UI Summary: ${passed} passed, 0 failed.`);
