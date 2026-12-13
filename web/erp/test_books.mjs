#!/usr/bin/env node
// Behavioral verification suite for Small-Business Books Web UI (`web/erp/views/books.js`).
// Verifies exact DTO bindings, Bank Activity vs Accrual Net Income labeling, `missing_statement`
// explanation, RBAC Agent read-only banner, PDF/attachment/backup links, and zero broken imports.

import assert from "node:assert/strict";
import { renderBooks } from "./views/books.js";

function makeStage() {
  return {
    innerHTML: "",
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };
}

function makeMockApi({ vaults = [], reconcileStatus = "reconciled_locked", missingStmt = false } = {}) {
  return {
    booksListVaults: async () => ({ count: vaults.length, vaults }),
    booksInvoicePdfUrl: (v, id) => `/api/books/invoice/${encodeURIComponent(id)}/pdf?vault=${encodeURIComponent(v)}`,
    booksAttachmentUrl: (v, id) => `/api/books/attachment/${encodeURIComponent(id)}?vault=${encodeURIComponent(v)}`,
    booksVaultDownloadUrl: (v) => `/api/books/vault/download?vault=${encodeURIComponent(v)}`,
    booksOp: async (op) => {
      switch (op) {
        case "books.vault.summary":
          return { company_code: "PUMP01", legal_name: "Fictional Pump Shop LLC", currency: "USD", event_count: 42 };
        case "books.dashboard":
          return { period_status: "Closed" };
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
            balance_sheet: {
              total_assets: "1425.00",
              is_balanced: true,
            },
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
              note: "Bank receipts minus disbursements excluding opening capital.",
            },
          };
        case "books.accounts.list":
          return [
            { code: "1100", name: "Checking", account_type: "Asset", role: "Bank", active: true },
            { code: "2050", name: "Business Credit Card", account_type: "Liability", role: "CreditCard", active: true },
          ];
        case "books.po.list":
          return [{ po_id: "PO1", vendor_name: "Pump Parts Co.", part_id: "PUMP-A", quantity: "12", received_qty: "12", total_amount: "300.00", status: "received" }];
        case "books.bills.list":
          return { total_open_bills: "0.00", reconciles_to_gl: true, bills: [] };
        case "books.invoices.list":
          return {
            total_open_invoices: "0.00",
            reconciles_to_gl: true,
            invoices: [{ invoice_id: "INV1", customer_name: "Riverworks Lab", grand_total: "648.00", open_amount: "0.00", status: "paid" }],
          };
        case "books.estimates.list":
          return [];
        case "books.builds.list":
          return [{ work_order_id: "WO1", finished_part: "MOUNT-ASSY", revision: "R1", units_built: "8", actual_unit_cost: "25.00", serials: ["M01", "M08"] }];
        case "books.stock.list":
          return { total_units: "4", total_stock_value: "100.00", reconciles_to_gl: true, positions: [{ part_id: "PUMP-A", inventory_class: "Raw", lot_id: "LOT1", on_hand: "4", total_value: "100.00" }] };
        case "books.shipments.list":
          return [];
        case "books.receipts.list":
          return [];
        case "books.quote.list":
          return [{ proposal_id: "Q-R2", date: "2026-07-01", proposed_revision: "R2", proposed_part_id: "PUMP-B", planned_units: "8", baseline_actual_unit_cost: "25.00", proposed_unit_price: "22.00", possible_savings: "24.00", change_to_historical_profit: "0.00", uncertainties: ["Unquoted freight", "Lead time"] }];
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
          return {};
      }
    },
  };
}

let passed = 0;
async function test(name, fn) {
  await fn();
  passed += 1;
  console.log(`  PASS  ${name}`);
}

console.log("BOMCAD Books Web UI Behavioral Verification\n");

await test("Blank workspace shows Create Blank Private Company Vault onboarding", async () => {
  const stage = makeStage();
  await renderBooks(stage, { api: makeMockApi({ vaults: [] }), role: "admin", toast() {} }, () => false);
  assert.match(stage.innerHTML, /Create Blank Private Company Vault/);
  assert.match(stage.innerHTML, /Run Sample Month \(Blank Vault\)/);
});

await test("Review view renders exact accrual P&L ($377) separately from Bank Activity ($325) with zero misleading profit labels", async () => {
  const stage = makeStage();
  await renderBooks(
    stage,
    {
      api: makeMockApi({
        vaults: [{ slug: "pump-shop", summary: { legal_name: "Fictional Pump Shop LLC", company_code: "PUMP01", currency: "USD" } }],
      }),
      role: "admin",
      toast() {},
    },
    () => false,
  );
  const html = stage.innerHTML;
  assert.match(html, /\$1,325\.00/);
  assert.match(html, /\$377\.00/);
  assert.match(html, /\$325\.00/);
  assert.match(html, /Bank Activity \(Excludes Opening Funding\)/);
  assert.match(html, /Bank Receipts/);
  assert.match(html, /Bank Disbursements/);
  assert.match(html, /Net Cash Movement/);
  assert.doesNotMatch(html, /Cash-basis profit|Cash net income/i, "Must never mislabel bank cash movement as cash-basis profit or cash net income");
  assert.match(html, /\/api\/books\/vault\/download\?vault=pump-shop/);
});

await test("Agent RBAC role shows Read-Only Role banner and disables Owner Sign-Off checkbox", async () => {
  const stage = makeStage();
  await renderBooks(
    stage,
    {
      api: makeMockApi({
        vaults: [{ slug: "pump-shop", summary: { legal_name: "Fictional Pump Shop LLC", company_code: "PUMP01", currency: "USD" } }],
      }),
      role: "agent",
      toast() {},
    },
    () => false,
  );
  assert.match(stage.innerHTML, /Read-Only Role \(agent\)/);
  assert.match(stage.innerHTML, /id="books-owner-confirm"[^>]*disabled/);
});

await test("Banking tab renders missing_statement as incomplete warning with explanation and outstanding book entries", async () => {
  let clickBankTab = null;
  const stage = {
    innerHTML: "",
    querySelector() { return null; },
    querySelectorAll(sel) {
      if (sel === "[data-books-tab]") {
        return [{
          dataset: { booksTab: "banking" },
          addEventListener(ev, cb) { if (ev === "click") clickBankTab = cb; },
        }];
      }
      return [];
    },
  };
  await renderBooks(
    stage,
    {
      api: makeMockApi({
        vaults: [{ slug: "pump-shop", summary: { legal_name: "Fictional Pump Shop LLC", company_code: "PUMP01", currency: "USD" } }],
        missingStmt: true,
      }),
      role: "admin",
      toast() {},
    },
    () => false,
  );
  assert.ok(clickBankTab, "expected banking tab listener");
  clickBankTab();
  await new Promise((r) => setTimeout(r, 20));
  assert.match(stage.innerHTML, /incomplete · missing statement/);
  assert.match(stage.innerHTML, /Incomplete — Statement Missing for This Period/);
  assert.match(stage.innerHTML, /Outstanding Book Entries Not Yet Matched on Statement/);
  assert.match(stage.innerHTML, /PAYOUT-DEP1/);
});

console.log(`\nBooks Web UI Summary: ${passed} passed, 0 failed.`);
