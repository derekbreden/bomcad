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
  const elements = new Map();
  let html = "";
  let renderCount = 0;
  function element(selector) {
    if (!elements.has(selector)) {
      elements.set(selector, {
        checked: false, open: false, innerHTML: "",
        addEventListener(event, cb) { listeners.set(`${selector}:${event}`, cb); },
        showModal() { this.open = true; },
        close() { this.open = false; },
        querySelector() { return null; },
        focus() {},
      });
    }
    return elements.get(selector);
  }
  return {
    get innerHTML() { return html; },
    set innerHTML(v) {
      html = v;
      renderCount++;
      listeners.clear();
      elements.clear();
      element("#books-owner-confirm").checked = /id="books-owner-confirm"[^>]*checked/.test(v);
    },
    get renderCount() { return renderCount; },
    get inlineFeedback() { return element("#books-inline-feedback").innerHTML; },
    get approvalOpen() { return element("#books-signoff-bar").open; },
    get ownerCheckboxChecked() { return element("#books-owner-confirm").checked; },
    listener(key) { return listeners.get(key); },
    trigger(key, ev = {}) {
      const cb = listeners.get(key);
      if (!cb) throw new Error(`No listener registered for ${key}`);
      if (key === "#books-owner-confirm:change") element("#books-owner-confirm").checked = ev.target.checked;
      return cb(ev);
    },
    approve() {
      assert.ok(this.approvalOpen, "Owner review must be visible");
      this.trigger("#books-owner-confirm:change", { target: { checked: true } });
      return this.trigger("#books-confirm-action:click");
    },
    querySelector(sel) {
      if (sel.startsWith("#books-") && html.includes(`id="${sel.slice(1)}"`)) return element(sel);
      return null;
    },
    querySelectorAll(sel) {
      if (sel === "[data-books-tab]") {
        return [...html.matchAll(/data-books-tab="([^"]+)"/g)].map(([, id]) => ({
          dataset: { booksTab: id },
          addEventListener(ev, cb) { listeners.set(`tab:${id}:${ev}`, cb); },
        }));
      }
      return [];
    },
  };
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
        case "books.vault.restore":
          return { trial_balance_balanced: true };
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
  assert.match(stage.innerHTML, /Create a blank company/);
  assert.equal(stage.ownerCheckboxChecked, false, "Owner Sign-Off must start unchecked");
  assert.doesNotMatch(stage.innerHTML, /value="my-pump-shop"|value="Garage Hardware LLC"|value="SHOP01"/);
  assert.match(stage.innerHTML, /Create sample company/);
});

await test("Submitting opens an action-specific review, keeps typed inputs and requires fresh confirmation", async () => {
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
    assert.equal(stage.approvalOpen, true);
    assert.match(stage.querySelector("#books-action-details").innerHTML, /Real Workshop/);
    assert.match(stage.querySelector("#books-action-details").innerHTML, /\$1,500\.00/);
    await stage.trigger("#books-confirm-action:click");
    assert.equal(calls.filter((c) => c.op === "books.opening.record").length, 0);

    stage.trigger("#books-cancel-action:click");
    assert.equal(stage.approvalOpen, false);
    assert.equal(stage.renderCount, rendersBefore);
    await stage.trigger("#books-opening-form:submit", { preventDefault() {}, target: {} });
    await stage.approve();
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
  assert.doesNotMatch(html, /\$[\d,.]+ USD/);
  assert.equal(html.match(/<dt>/g).length, 4);
  assert.match(html, /Ledger balanced/);
  assert.match(html, /\$377\.00/);
  assert.match(html, /\$325\.00/);
  assert.match(html, /Bank activity excluding opening funding/);
  assert.match(html, /Bank receipts/);
  assert.match(html, /Bank payments/);
  assert.match(html, /Net cash movement/);
  assert.doesNotMatch(html, /Cash-basis profit|Cash net income/i);
});

await test("Money In exposes manual Shipment & linked Invoice forms with zero pre-filled sample data, and hides Test Link on paid invoices", async () => {
  const calls = [];
  const stage = makeInteractiveStage();
  const vaults = [{ slug: "open-shop", summary: { meta: { legal_name: "Fictional Valve Works", company_code: "VALV01", currency: "USD" } } }];
  await renderBooks(stage, { api: makeMockApi({ vaults, periodStatus: "open", calls }), role: "admin", toast() {} }, () => false);

  await stage.trigger("tab:money_in:click");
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
    await stage.approve();
    const shipCall = calls.find((c) => c.op === "books.shipments.record");
    assert.ok(shipCall, "Manual shipment form must call books.shipments.record");
    assert.equal(shipCall.body.shipment_id, "MY-SHP-1");
    assert.equal(shipCall.body.work_order_id, "WO-7");
    assert.deepEqual(shipCall.body.serials, ["V01", "V02"]);

    // Sign-off reset -> re-confirm for invoice linked to shipment!
    assert.equal(stage.ownerCheckboxChecked, false);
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
    await stage.approve();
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

  await stage.trigger("tab:builds_close:click");
  const html = stage.innerHTML;

  assert.match(html, /Revenue, cost and gross profit by build/);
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

  await stage.trigger("tab:banking:click");
  const html = stage.innerHTML;

  assert.match(html, /incomplete · missing statement/);
  assert.match(html, /Statement needed/);
  assert.match(html, /Unmatched entries/);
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

const companyA = { slug: "alpha", summary: { meta: { legal_name: "Iron & Wood", company_code: "IW", currency: "USD" } } };
const companyB = { slug: "beta", summary: { meta: { legal_name: "Second Shop", company_code: "SS", currency: "USD" } } };
const changeTo = (value) => ({ target: { value } });
const selectCompany = (rail, slug) => rail.trigger("#books-vault-select:change", changeTo(slug));

await test("A dedicated Books rail owns the company selector, unambiguous copy names and current section", async () => {
  const stage = makeInteractiveStage();
  const booksRail = makeInteractiveStage();
  const copy = { ...companyA, slug: "alpha-restored" };
  const api = makeMockApi({ vaults: [companyA, copy] });
  const context = [];
  let closed = 0;
  const cleanup = await renderBooks(stage, {
    api, booksRail, booksSection: "money_in", setBooksContext: (c) => context.push(c),
    closeNavigation() { closed++; },
  });
  assert.doesNotMatch(stage.innerHTML, /id="books-vault-select"|data-books-tab=/);
  assert.match(stage.innerHTML, /<h1[^>]*>Money in<\/h1>/);
  assert.match(booksRail.innerHTML, /Iron &amp; Wood/);
  assert.match(booksRail.innerHTML, /IW · USD · alpha-restored/);
  assert.equal(booksRail.innerHTML.match(/data-books-tab=/g).length, 5);
  assert.equal(booksRail.innerHTML.match(/aria-current="page"/g).length, 1);
  assert.match(booksRail.innerHTML, /data-books-tab="money_in" aria-current="page"/);
  assert.deepEqual(context.at(-1), { company: "Iron & Wood", section: "Money in", id: "money_in", slug: "alpha" });
  await booksRail.trigger("tab:money_out:click");
  assert.deepEqual(context.at(-1), { company: "Iron & Wood", section: "Money out", id: "money_out", slug: "alpha" });
  assert.equal(closed, 1);
  cleanup();
  assert.equal(booksRail.innerHTML, "");
  await renderBooks(stage, { api, booksRail, booksSection: "" });
  assert.match(booksRail.innerHTML, /data-books-tab="money_out" aria-current="page"/);
});

await test("A → B → A restores each company's dates, resets the bank account and lands on Review", async () => {
  const calls = [];
  const stage = makeInteractiveStage();
  const rail = makeInteractiveStage();
  const api = makeMockApi({ vaults: [companyA, companyB], calls });
  await renderBooks(stage, { api, booksRail: rail });
  await stage.trigger("#books-from:change", changeTo("2026-06-05"));
  assert.match(stage.innerHTML, /Custom range/);
  await rail.trigger("tab:banking:click");
  await stage.trigger("#books-bank-account:change", changeTo("2050"));
  await selectCompany(rail, "beta");
  assert.match(stage.innerHTML, /<h1[^>]*>Review<\/h1>/);
  assert.equal(calls.findLast(({ op }) => op === "books.reconcile.status").body.account_code, "1100");
  await stage.trigger("#books-period-jump:change", changeTo("2026-02"));
  await selectCompany(rail, "alpha");
  assert.deepEqual(calls.findLast(({ op }) => op === "books.reports.statements").body,
    { vault: "alpha", from: "2026-06-05", to: "2026-06-30", basis: "accrual" });
  await selectCompany(rail, "beta");
  assert.deepEqual(calls.findLast(({ op }) => op === "books.reports.statements").body,
    { vault: "beta", from: "2026-02-01", to: "2026-02-28", basis: "accrual" });
  assert.equal(calls.filter(({ body }) => body.confirmed).length, 0);
});

await test("Reload remembers the company per workspace and asks for a choice when that vault is missing", async () => {
  const saved = Object.getOwnPropertyDescriptor(globalThis, "sessionStorage");
  const values = new Map();
  Object.defineProperty(globalThis, "sessionStorage", { configurable: true, value: {
    getItem: (key) => values.get(key), setItem: (key, value) => values.set(key, value),
  } });
  try {
    const stage = makeInteractiveStage();
    const calls = [];
    const vaults = [companyA, companyB];
    const reload = (workspace) => renderBooks(stage, { api: makeMockApi({ vaults, calls }), health: { workspace } });
    await reload("/shop-1");
    await selectCompany(stage, "beta");
    await reload("/shop-2");
    assert.match(stage.innerHTML, /value="alpha" selected/);
    await reload("/shop-1");
    assert.match(stage.innerHTML, /value="beta" selected/);
    vaults.pop();
    calls.length = 0;
    await reload("/shop-1");
    assert.match(stage.innerHTML, /vault “beta” is unavailable/);
    assert.doesNotMatch(stage.innerHTML, /<form|id="books-owner-confirm"/);
    assert.equal(calls.length, 0);
    await stage.trigger("#books-choose-company:change", changeTo("alpha"));
    await reload("/shop-1");
    assert.match(stage.innerHTML, /class="books-company-static"[^>]*data-vault="alpha"/);
    assert.match(stage.innerHTML, /Iron &amp; Wood/);
    assert.doesNotMatch(stage.innerHTML, /class="books-picker"|id="books-vault-select"/);
  } finally {
    if (saved) Object.defineProperty(globalThis, "sessionStorage", saved);
    else delete globalThis.sessionStorage;
  }
});

await test("A late response for B cannot overwrite A or re-enable a detached form", async () => {
  const stage = makeInteractiveStage();
  const booksRail = makeInteractiveStage();
  const api = makeMockApi({ vaults: [companyA, companyB] });
  const respond = api.booksOp;
  const started = Promise.withResolvers();
  const release = Promise.withResolvers();
  api.booksOp = async (op, body) => {
    if (body.vault === "beta" && op === "books.reports.statements") {
      started.resolve();
      await release.promise;
      return { checking_balance: "90001.00" };
    }
    return respond(op, body);
  };
  const contexts = [];
  await renderBooks(stage, { api, booksRail, booksSection: "builds_close", setBooksContext: (c) => contexts.push(c) });
  const detached = stage.listener("#books-close-month-btn:click");
  const openingB = selectCompany(booksRail, "beta");
  await started.promise;
  assert.doesNotMatch(stage.innerHTML, /<form|books-close-month-btn/);
  await selectCompany(booksRail, "alpha");
  release.resolve();
  await openingB;
  detached();
  assert.equal(stage.approvalOpen, false);
  assert.equal(contexts.at(-1).slug, "alpha");
  assert.doesNotMatch(stage.innerHTML, /90,001/);
  assert.match(stage.innerHTML, /1,325/);
});

await test("Company, section, period and role changes discard approval before posting", async () => {
  const calls = [];
  const stage = makeInteractiveStage();
  const rail = makeInteractiveStage();
  const ctx = { api: makeMockApi({ vaults: [companyA, companyB], calls }), booksRail: rail, role: "admin" };
  await renderBooks(stage, ctx);
  for (const leave of [
    () => rail.trigger("tab:review:click"),
    () => stage.trigger("#books-period-jump:change", changeTo("2026-05")),
    () => selectCompany(rail, "beta"),
    () => { ctx.role = "agent"; },
  ]) {
    await rail.trigger("tab:builds_close:click");
    stage.trigger("#books-close-month-btn:click");
    assert.equal(stage.approvalOpen, true);
    stage.trigger("#books-owner-confirm:change", { target: { checked: true } });
    const oldConfirm = stage.listener("#books-confirm-action:click");
    await leave();
    await oldConfirm();
    assert.equal(stage.ownerCheckboxChecked, false);
    assert.equal(stage.approvalOpen, false);
    assert.equal(calls.filter(({ body }) => body.confirmed).length, 0);
  }
});

await test("Double confirmation yields one write and rejected posts keep the form for correction", async () => {
  const stage = makeInteractiveStage();
  const rail = makeInteractiveStage();
  const api = makeMockApi({ vaults: [companyA, companyB] });
  const release = Promise.withResolvers();
  const respond = api.booksOp;
  const writes = [];
  api.booksOp = async (op, body) => {
    if (!body.confirmed) return respond(op, body);
    writes.push({ op, body });
    await release.promise;
    throw new Error("Rejected test posting");
  };
  await renderBooks(stage, { api, booksRail: rail, booksSection: "builds_close" });
  const renders = stage.renderCount;
  stage.trigger("#books-close-month-btn:click");
  const sent = stage.approve();
  await stage.trigger("#books-confirm-action:click");
  await selectCompany(rail, "beta");
  assert.equal(writes.length, 1);
  assert.equal(writes[0].body.vault, "alpha");
  release.resolve();
  await sent;
  assert.equal(rail.inert, false);
  assert.equal(stage.approvalOpen, false);
  assert.equal(stage.ownerCheckboxChecked, false);
  assert.equal(stage.renderCount, renders);
  assert.match(stage.inlineFeedback, /Rejected test posting/);
  stage.trigger("#books-close-month-btn:click");
  assert.equal(stage.approvalOpen, true);
  assert.equal(stage.ownerCheckboxChecked, false);
});

await test("Creating, sampling and restoring each require review and open the new vault on Review", async () => {
  const stage = makeInteractiveStage();
  const vaults = [companyA];
  const api = makeMockApi({ vaults });
  const respond = api.booksOp;
  const changed = [];
  api.booksOp = async (op, body) => {
    if (body.confirmed) changed.push(body.vault || body.dest_vault);
    if (op === "books.vault.create") vaults.push({ slug: body.vault, summary: { meta: body } });
    if (op === "books.vault.restore") vaults.push({ ...vaults.at(-1), slug: body.dest_vault });
    return respond(op, body);
  };
  const contexts = [];
  await renderBooks(stage, { api, booksSection: "banking", setBooksContext: (current) => contexts.push(current) });
  const orig = globalThis.FormData;
  try {
    globalThis.FormData = class { constructor() { return makeFakeFormData({
      vault: "blank", legal_name: "New Workshop", company_code: "NEW", currency: "USD",
    }); } };
    await stage.trigger("#books-create-vault-form:submit", { preventDefault() {}, target: {} });
  } finally { globalThis.FormData = orig; }
  assert.match(stage.querySelector("#books-action-details").innerHTML, /New Workshop/);
  assert.equal(changed.length, 0);
  await stage.approve();
  assert.deepEqual(changed, ["blank"]);
  assert.equal(contexts.at(-1).slug, "blank");
  assert.equal(contexts.at(-1).id, "review");
  changed.length = 0;
  await stage.trigger("#books-run-sample:click");
  assert.equal(changed.length, 0);
  await stage.approve();
  const sample = contexts.at(-1).slug;
  assert.match(sample, /^sample-workshop-/);
  assert.ok(changed.length > 15 && changed.every((slug) => slug === sample));
  await stage.trigger("tab:builds_close:click");
  changed.length = 0;
  await stage.trigger("#books-export-restore-btn:click");
  assert.equal(changed.length, 0);
  await stage.approve();
  assert.deepEqual(changed, [sample, contexts.at(-1).slug]);
  assert.ok(contexts.at(-1).slug.startsWith(sample + "-restored-"));
  assert.equal(contexts.at(-1).id, "review");
  assert.equal(stage.ownerCheckboxChecked, false);
});

await test("Read-only users can navigate, view PDF and backup links and estimate tax without clearing drafts", async () => {
  const stage = makeInteractiveStage();
  const calls = [];
  const api = makeMockApi({ vaults: [companyA, companyB], calls });
  const respond = api.booksOp;
  api.booksOp = async (op, body) => {
    if (op === "books.tax.quote") return { jurisdiction: "NE", supported: true, tax_total: "8.50", filing_status: "estimate_only" };
    return respond(op, body);
  };
  const orig = globalThis.FormData;
  try {
    globalThis.FormData = class { constructor() { return makeFakeFormData({ ship_to_state: "NE", subtotal: "100" }); } };
    await renderBooks(stage, { api, role: "agent" });
    await selectCompany(stage, "beta");
    await stage.trigger("tab:money_in:click");
    assert.match(stage.innerHTML, /invoice\/INV-OPEN\/pdf\?vault=beta/);
    assert.match(stage.innerHTML, /vault\/download\?vault=beta/);
    const renders = stage.renderCount;
    await stage.trigger("#books-tax-quote-form:submit", { preventDefault() {}, target: {} });
    assert.match(stage.querySelector("#books-tax-result").innerHTML, /\$8\.50/);
    assert.equal(stage.renderCount, renders);
    await stage.trigger("#books-run-sample:click");
    assert.equal(stage.approvalOpen, false);
    assert.equal(calls.filter(({ body }) => body.confirmed).length, 0);
  } finally { globalThis.FormData = orig; }
});

await test("An unbalanced restore stays on the original company and reports the verification failure", async () => {
  const stage = makeInteractiveStage();
  const api = makeMockApi({ vaults: [companyA] });
  const respond = api.booksOp;
  api.booksOp = async (op, body) => op === "books.vault.restore" ? { trial_balance_balanced: false } : respond(op, body);
  await renderBooks(stage, { api, booksSection: "builds_close" });
  stage.trigger("#books-export-restore-btn:click");
  await stage.approve();
  assert.match(stage.inlineFeedback, /failed the trial balance check/);
  assert.match(stage.innerHTML, /class="books-company-static"[^>]*data-vault="alpha"/);
  assert.doesNotMatch(stage.innerHTML, /class="books-picker"|id="books-vault-select"/);
  assert.equal(stage.ownerCheckboxChecked, false);
});

await test("Single-company Books renders a static label without a switcher chevron; multi-company renders #books-vault-select", async () => {
  const stage = makeInteractiveStage();
  const rail = makeInteractiveStage();
  await renderBooks(stage, { api: makeMockApi({ vaults: [companyA] }), booksRail: rail });
  assert.match(rail.innerHTML, /class="books-company-static"[^>]*data-vault="alpha"/);
  assert.match(rail.innerHTML, /Iron &amp; Wood/);
  assert.doesNotMatch(rail.innerHTML, /class="books-picker"|id="books-vault-select"/);

  await renderBooks(stage, { api: makeMockApi({ vaults: [companyA, companyB] }), booksRail: rail });
  assert.match(rail.innerHTML, /class="books-picker"/);
  assert.match(rail.innerHTML, /id="books-vault-select"/);
  assert.match(rail.innerHTML, /value="alpha" selected/);
});

await test("Leaving Books during sample creation stops follow-up writes in the old role", async () => {
  const calls = [];
  const stage = makeInteractiveStage();
  const rail = makeInteractiveStage();
  const api = makeMockApi({ vaults: [companyA], calls });
  const respond = api.booksOp;
  const release = Promise.withResolvers();
  api.booksOp = async (op, body) => {
    const result = await respond(op, body);
    if (op === "books.vault.create") await release.promise;
    return result;
  };
  const cleanup = await renderBooks(stage, { api, booksRail: rail });
  stage.trigger("#books-run-sample:click");
  const saving = stage.approve();
  cleanup();
  release.resolve();
  await saving;
  assert.deepEqual(calls.filter(({ body }) => body.confirmed).map(({ op }) => op), ["books.vault.create"]);
  assert.equal(rail.innerHTML, "");
});

console.log(`\nBooks Web UI Summary: ${passed} passed, 0 failed.`);
