// Owner-Facing Small-Business Books View (`#books`)
// Backed 100% by portable per-customer private SQLite vaults via `/api/books/*` (`bomcad-books`).
// Zero hardcoded case results; zero live bank, payment, or payroll credentials.

import { esc, fmtMoney, fmtQty, toNum } from "../lib/format.js";
import { badge, banner, emptyState, errorBanner, kpiCard, loadingState, statusTone } from "../lib/ui.js";

const TABS = [
  { id: "review", label: "Review & Statements" },
  { id: "money_out", label: "Money Out" },
  { id: "money_in", label: "Money In" },
  { id: "banking", label: "Bank & Reconcile" },
  { id: "builds_close", label: "Builds, Margin & Close" },
];

const PUMP_SHOP_CHECKING_CSV = [
  "date,id,description,amount",
  "2026-06-08,B1,Credit card payment,-300.00",
  "2026-06-18,B2,Card processor deposit,630.00",
  "2026-06-30,B3,Monthly bank service fee,-5.00",
].join("\n");

const PUMP_SHOP_CARD_CSV = [
  "date,id,description,amount",
  "2026-06-05,C1,Pump Parts Co.,300.00",
  "2026-06-08,C2,Card payment - thank you,-300.00",
].join("\n");

const viewState = {
  vault: "",
  tab: "review",
  basis: "accrual",
  from: "2026-06-01",
  to: "2026-06-30",
  bankAccount: "1100",
  confirmed: true,
  lastNotice: null,
  lastError: null,
  taxQuote: null,
  lastExport: null,
  lastPayroll: null,
  showCreateVault: false,
  walkthroughRunning: false,
  walkthroughLog: [],
};

function isZeroDec(val) {
  const n = toNum(val, NaN);
  return Number.isFinite(n) && Math.abs(n) < 1e-6;
}

function moneyCell(val, ccy = "USD") {
  return `<span class="mono">${esc(fmtMoney(val, ccy))}</span>`;
}

function booksTone(status) {
  const s = String(status || "").toLowerCase();
  if (
    s === "reconciled_locked" ||
    s === "ready_to_lock" ||
    s === "paid" ||
    s === "matched" ||
    s === "approved" ||
    s === "closed"
  ) {
    return "pass";
  }
  if (
    s === "unreconciled" ||
    s === "modified_cleared_item" ||
    s === "overdue" ||
    s === "unbalanced" ||
    s === "invalid"
  ) {
    return "danger";
  }
  if (
    s === "missing_statement" ||
    s === "pending" ||
    s === "partial" ||
    s === "needs_review" ||
    s === "partially_received" ||
    s === "unmatched"
  ) {
    return "warn";
  }
  return statusTone(status);
}

function humanStatusLabel(status) {
  const s = String(status || "").toLowerCase();
  if (s === "missing_statement") return "incomplete · missing statement";
  if (s === "reconciled_locked") return "reconciled & locked";
  if (s === "ready_to_lock") return "ready to lock ($0.00 diff)";
  if (s === "modified_cleared_item") return "cleared item modified";
  return String(status || "—").replaceAll("_", " ");
}

export async function renderBooks(container, ctx, isStale = () => false) {
  const { api, toast } = ctx;
  const getRole = () => ctx.role || "admin";
  container.innerHTML = loadingState("Loading private SQLite Books workspace…");

  async function refresh() {
    if (isStale()) return;
    let vaultsData;
    try {
      vaultsData = await api.booksListVaults();
    } catch (err) {
      if (isStale()) return;
      container.innerHTML = errorBanner(err, { context: "Could not load Books vaults" });
      return;
    }
    if (isStale()) return;

    const vaults = Array.isArray(vaultsData?.vaults) ? vaultsData.vaults : [];
    if (!viewState.vault || !vaults.some((v) => v.slug === viewState.vault)) {
      viewState.vault = vaults[0]?.slug || "";
    }

    let snapshot = null;
    if (viewState.vault) {
      try {
        const [
          summary,
          dashboard,
          statements,
          accounts,
          pos,
          bills,
          invoices,
          estimates,
          builds,
          stock,
          shipments,
          receipts,
          quotes,
          stmtLines,
          reconcile,
        ] = await Promise.all([
          api.booksOp("books.vault.summary", { vault: viewState.vault }),
          api.booksOp("books.dashboard", { vault: viewState.vault, as_of: viewState.to }),
          api.booksOp("books.reports.statements", {
            vault: viewState.vault,
            from: viewState.from,
            to: viewState.to,
            basis: viewState.basis,
          }),
          api.booksOp("books.accounts.list", { vault: viewState.vault, as_of: viewState.to }),
          api.booksOp("books.po.list", { vault: viewState.vault }),
          api.booksOp("books.bills.list", { vault: viewState.vault, as_of: viewState.to }),
          api.booksOp("books.invoices.list", { vault: viewState.vault, as_of: viewState.to }),
          api.booksOp("books.estimates.list", { vault: viewState.vault }),
          api.booksOp("books.builds.list", { vault: viewState.vault }),
          api.booksOp("books.stock.list", { vault: viewState.vault, as_of: viewState.to }),
          api.booksOp("books.shipments.list", { vault: viewState.vault }),
          api.booksOp("books.receipts.list", { vault: viewState.vault }),
          api.booksOp("books.quote.list", { vault: viewState.vault }),
          api.booksOp("books.statements.list", { vault: viewState.vault, account_code: viewState.bankAccount }),
          api.booksOp("books.reconcile.status", {
            vault: viewState.vault,
            account_code: viewState.bankAccount,
            cutoff_date: viewState.to,
          }),
        ]);
        snapshot = {
          summary,
          dashboard,
          statements,
          accounts: Array.isArray(accounts) ? accounts : [],
          pos: Array.isArray(pos) ? pos : [],
          bills,
          invoices,
          estimates: Array.isArray(estimates) ? estimates : [],
          builds: Array.isArray(builds) ? builds : [],
          stock,
          shipments: Array.isArray(shipments) ? shipments : [],
          receipts: Array.isArray(receipts) ? receipts : [],
          quotes: Array.isArray(quotes) ? quotes : [],
          stmtLines: Array.isArray(stmtLines) ? stmtLines : [],
          reconcile,
        };
      } catch (err) {
        viewState.lastError = err;
      }
    }

    if (isStale()) return;
    renderShell(vaults, snapshot);
    bindEvents(vaults, snapshot);
  }

  async function runMutation(op, payload, successMsg) {
    viewState.lastError = null;
    if (!viewState.confirmed) {
      viewState.lastNotice = {
        tone: "warn",
        title: "Owner Confirmation Required",
        message: "Check the Owner Sign-Off box before posting changes to the private company ledger.",
      };
      await refresh();
      return null;
    }
    try {
      const data = await api.booksOp(op, {
        ...payload,
        confirmed: true,
      });
      viewState.lastNotice = {
        tone: "pass",
        title: successMsg || `${op} completed`,
        message: "Committed to private SQLite company vault.",
      };
      toast?.(successMsg || `${op} saved`, "pass");
      await refresh();
      return data;
    } catch (err) {
      viewState.lastError = err;
      toast?.(err?.message || `Failed: ${op}`, "danger");
      await refresh();
      return null;
    }
  }

  async function runGuidedPumpShopMonth() {
    if (!viewState.confirmed) {
      viewState.lastNotice = {
        tone: "warn",
        title: "Owner Confirmation Required",
        message: "Enable Owner Sign-Off before running the guided sample month on a fresh private vault.",
      };
      await refresh();
      return;
    }
    viewState.walkthroughRunning = true;
    viewState.walkthroughLog = [];
    viewState.lastError = null;
    const slug = `pump-shop-${Date.now().toString(36).slice(-5)}`;
    const step = async (label, op, payload) => {
      const res = await api.booksOp(op, { ...payload, confirmed: true });
      viewState.walkthroughLog.push(`${label} ✓`);
      return res;
    };

    try {
      await step("1. Blank private SQLite vault created", "books.vault.create", {
        vault: slug,
        company_code: "PUMP01",
        legal_name: "Fictional Pump Shop LLC",
        currency: "USD",
        fiscal_year_start_month: 1,
        linked_cad_project: "examples/pump-mount",
        country_iso2: "US",
      });
      viewState.vault = slug;
      viewState.from = "2026-06-01";
      viewState.to = "2026-06-30";

      await step("2. Opening checking balance ($1,000)", "books.opening.record", {
        vault: slug,
        entry_id: "OPEN-2026-06",
        date: "2026-06-01",
        memo: "Opening checking cash",
        lines: [
          { account: "1100", amount: "1000.00" },
          { account: "3000", amount: "1000.00" },
        ],
      });
      await step("3. Purchase order PO1 (12 × $25)", "books.po.create", {
        vault: slug,
        po_id: "PO1",
        date: "2026-06-02",
        vendor_id: "V-PUMP",
        vendor_name: "Pump Parts Co.",
        part_id: "PUMP-A",
        description: "Pump Housing Assembly",
        quantity: "12",
        unit_price: "25.00",
      });
      await step("4. Receive 12 units into LOT1 (REC1)", "books.po.receive", {
        vault: slug,
        receipt_id: "REC1",
        po_id: "PO1",
        date: "2026-06-03",
        lot_id: "LOT1",
        quantity: "12",
      });
      await step("5. Vendor bill BILL1 ($300) clearing GR/IR", "books.bills.record", {
        vault: slug,
        bill_id: "BILL1",
        date: "2026-06-04",
        due_date: "2026-06-19",
        vendor_id: "V-PUMP",
        vendor_name: "Pump Parts Co.",
        printed_reference: "BILL1",
        receipt_id: "REC1",
        description: "Pump parts lot LOT1",
        amount: "300.00",
      });
      await step("6. Pay BILL1 on business credit card (CP1)", "books.bills.pay", {
        vault: slug,
        payment_id: "CP1",
        bill_id: "BILL1",
        vendor_id: "V-PUMP",
        date: "2026-06-05",
        amount: "300.00",
        pay_from_account: "2050",
        reference: "Card payment",
      });
      await step("7. Pay off credit card from checking (CARDPAY1)", "books.transfer.record", {
        vault: slug,
        transfer_id: "CARDPAY1",
        date: "2026-06-08",
        from_account: "1100",
        to_account: "2050",
        amount: "300.00",
        memo: "Pay business credit card",
      });
      await step("8. Build 8 serialized assemblies M01..M08 (WO1, Rev R1)", "books.builds.record", {
        vault: slug,
        work_order_id: "WO1",
        date: "2026-06-10",
        component_part: "PUMP-A",
        component_lot: "LOT1",
        finished_part: "MOUNT-ASSY",
        revision: "R1",
        units: "8",
        component_qty_per_unit: "1",
        serials: ["M01", "M02", "M03", "M04", "M05", "M06", "M07", "M08"],
      });
      await step("9. Ship 8 units with FIFO COGS ($200) (SHIP1)", "books.shipments.record", {
        vault: slug,
        shipment_id: "SHIP1",
        work_order_id: "WO1",
        date: "2026-06-12",
        units: "8",
      });
      await step("10. Customer invoice INV1 ($600 + $48 illustrative tax)", "books.invoices.create", {
        vault: slug,
        invoice_id: "INV1",
        date: "2026-06-12",
        due_date: "2026-07-12",
        customer_id: "C-RIVER",
        customer_name: "Riverworks Lab",
        shipment_id: "SHIP1",
        lines: [
          {
            part_id: "MOUNT-ASSY",
            description: "Pump Mount Assembly (Rev R1)",
            quantity: "8",
            unit_price: "75.00",
            is_service: false,
          },
        ],
        tax_amount: "48.00",
        tax_note: "Illustrative 8% sales tax (verify jurisdiction filing separately)",
      });
      await step("11. Collect $648 into processor clearing (PAY1)", "books.payments.collect", {
        vault: slug,
        payment_id: "PAY1",
        invoice_id: "INV1",
        date: "2026-06-15",
        amount: "648.00",
        deposit_account: "1150",
        reference: "Card checkout",
      });
      await step("12. Processor payout DEP1 ($630 bank, $18 fee)", "books.payments.payout", {
        vault: slug,
        payout_id: "DEP1",
        date: "2026-06-18",
        bank_account: "1100",
        processor_account: "1150",
        fee_account: "6200",
        gross_collected: "648.00",
        fee_amount: "18.00",
        net_deposit: "630.00",
        reference: "Processor payout",
      });

      // Import checking statement TWICE to prove idempotency live.
      const checkingPayload = {
        vault: slug,
        account_code: "1100",
        format: "csv",
        source_label: "checking-june-2026.csv",
        statement_id: "STMT-CHK-2026-06",
        period_start: "2026-06-01",
        period_end: "2026-06-30",
        raw_content: PUMP_SHOP_CHECKING_CSV,
        opening_balance: "1000.00",
        closing_balance: "1325.00",
      };
      await step("13. Import checking statement CSV (1st pass)", "books.statements.import", checkingPayload);
      const dupChk = await step(
        "14. Re-import checking CSV (idempotent: 0 duplicates)",
        "books.statements.import",
        checkingPayload,
      );
      await step("15. Import credit card statement CSV", "books.statements.import", {
        vault: slug,
        account_code: "2050",
        format: "csv",
        source_label: "card-june-2026.csv",
        statement_id: "STMT-CARD-2026-06",
        period_start: "2026-06-01",
        period_end: "2026-06-30",
        raw_content: PUMP_SHOP_CARD_CSV,
        opening_balance: "0.00",
        closing_balance: "0.00",
      });

      const chkLines = await api.booksOp("books.statements.list", { vault: slug, account_code: "1100" });
      let b3Id = null;
      for (const l of chkLines || []) {
        if (l.external_id === "B3") {
          b3Id = l.line_id;
        } else if (l.suggested_matches?.[0]?.journal_entry_id) {
          await api.booksOp("books.statements.match", {
            vault: slug,
            line_id: l.line_id,
            journal_entry_id: l.suggested_matches[0].journal_entry_id,
            confirmed: true,
          });
        }
      }
      const cardLines = await api.booksOp("books.statements.list", { vault: slug, account_code: "2050" });
      for (const l of cardLines || []) {
        if (l.suggested_matches?.[0]?.journal_entry_id) {
          await api.booksOp("books.statements.match", {
            vault: slug,
            line_id: l.line_id,
            journal_entry_id: l.suggested_matches[0].journal_entry_id,
            confirmed: true,
          });
        }
      }
      viewState.walkthroughLog.push(
        `16. Matched checking & card lines (repeat skipped ${dupChk.duplicate_skipped_count}) ✓`,
      );

      if (b3Id) {
        await step("17. Record missing $5 bank fee (B3) & match", "books.statements.create_and_match", {
          vault: slug,
          line_id: b3Id,
          category_account: "6210",
          memo: "Monthly bank service fee",
        });
      }
      await step("18. Lock checking & credit card reconciliations ($0.00 diff)", "books.reconcile.complete", {
        vault: slug,
        reconciliation_id: "REC-1100-2026-06",
        account_code: "1100",
        cutoff_date: "2026-06-30",
        statement_opening: "1000.00",
        statement_closing: "1325.00",
      });
      await api.booksOp("books.reconcile.complete", {
        vault: slug,
        reconciliation_id: "REC-2050-2026-06",
        account_code: "2050",
        cutoff_date: "2026-06-30",
        statement_opening: "0.00",
        statement_closing: "0.00",
        confirmed: true,
      });
      await step("19. Close June 2026 books", "books.period.close", {
        vault: slug,
        year: 2026,
        month: 6,
      });

      viewState.lastNotice = {
        tone: "pass",
        title: `Completed June 2026 Pump Shop in private vault '${slug}'`,
        message: "Every number below is computed live from SQLite (`bomcad-finance` + `bomcad-ledger`).",
      };
      toast?.(`Pump Shop June 2026 complete in '${slug}'`, "pass");
    } catch (err) {
      viewState.lastError = err;
      toast?.(err?.message || "Walkthrough failed", "danger");
    } finally {
      viewState.walkthroughRunning = false;
      await refresh();
    }
  }

  function renderShell(vaults, snap) {
    const role = (getRole?.() || "admin").toLowerCase();
    const isAgent = role === "agent" || role === "auditor";
    const ccy = snap?.summary?.meta?.currency || snap?.summary?.currency || "USD";

    const vaultOptions = vaults
      .map(
        (v) => {
          const m = v.summary?.meta || v.summary || {};
          return `<option value="${esc(v.slug)}" ${v.slug === viewState.vault ? "selected" : ""}>${esc(m.legal_name || v.slug)} (${esc(m.company_code || v.slug)} · ${esc(m.currency || "USD")})</option>`;
        },
      )
      .join("");

    const tabsHtml = TABS.map(
      (t) =>
        `<button type="button" class="btn btn-sm ${viewState.tab === t.id ? "btn-primary" : "btn-subtle"}" data-books-tab="${esc(t.id)}">${esc(t.label)}</button>`,
    ).join("");

    const providerBannerHtml = `
      <div class="card" style="margin-bottom: var(--card-gap);">
        <div class="card-header" style="display:flex;flex-wrap:wrap;gap:10px;align-items:center;justify-content:space-between;">
          <div>
            <h2 style="margin:0;font-size:1.15rem;">Small-Business Books</h2>
            <div class="muted" style="font-size:0.85rem;">
              One portable private SQLite vault per customer — real double-entry GL, FIFO stock &amp; attachments, zero live credentials.
            </div>
          </div>
          <div style="display:flex;flex-wrap:wrap;gap:8px;align-items:center;">
            ${
              vaults.length
                ? `<select id="books-vault-select" class="top-select" aria-label="Active private company vault">${vaultOptions}</select>`
                : `<span class="badge badge-info">No vaults yet</span>`
            }
            <button type="button" id="books-toggle-create" class="btn btn-sm btn-subtle">+ Blank Company Vault</button>
            <button type="button" id="books-run-sample" class="btn btn-sm btn-primary" ${viewState.walkthroughRunning ? "disabled" : ""}>
              ${viewState.walkthroughRunning ? "Running Month…" : "Run Sample Month (Blank Vault)"}
            </button>
            ${
              viewState.vault
                ? `<a class="btn btn-sm btn-subtle" href="${esc(api.booksVaultDownloadUrl(viewState.vault))}" download>Download .tar.gz Backup</a>`
                : ""
            }
          </div>
        </div>
        <div class="card-body" style="display:flex;flex-wrap:wrap;gap:12px;align-items:center;justify-content:space-between;padding-top:10px;padding-bottom:10px;">
          <div style="display:flex;flex-wrap:wrap;gap:6px;align-items:center;">
            ${badge("SQLite Vault + Attachments: Local", "pass")}
            ${badge("CSV / OFX / OCR / PDF: Local", "pass")}
            ${badge("Bank Feeds / Stripe / Payroll / Tax Filing: Sandbox & Import Boundary", "info")}
          </div>
          <label style="display:inline-flex;align-items:center;gap:6px;font-size:0.85rem;cursor:pointer;">
            <input type="checkbox" id="books-owner-confirm" ${viewState.confirmed ? "checked" : ""} ${isAgent ? "disabled" : ""}>
            <span><strong>Owner Sign-Off</strong> (confirm posting changes)</span>
          </label>
        </div>
      </div>
    `;

    const rbacWarn = isAgent
      ? banner({
          tone: "warn",
          title: `Read-Only Role (${role})`,
          message:
            "Agents and Auditors can inspect books and draft previews, but cannot post accounting changes. Switch RBAC Role to Admin or Accountant in the header to post.",
        })
      : "";

    const noticeHtml = viewState.lastNotice ? banner(viewState.lastNotice) : "";
    const errHtml = viewState.lastError
      ? errorBanner(viewState.lastError, { context: "Books Operation Rejected" })
      : "";

    const createVaultHtml =
      viewState.showCreateVault || !vaults.length
        ? `
      <div class="card" style="margin-bottom: var(--card-gap);">
        <div class="card-header"><strong>Create Blank Private Company Vault</strong></div>
        <div class="card-body">
          <form id="books-create-vault-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(160px,1fr));gap:10px;align-items:end;">
            <label>Vault Slug<input name="vault" class="input" required placeholder="my-shop-2026" value="my-pump-shop"></label>
            <label>Company Code<input name="company_code" class="input" required placeholder="SHOP01" value="SHOP01"></label>
            <label>Legal Name<input name="legal_name" class="input" required placeholder="Garage Hardware LLC" value="Garage Hardware LLC"></label>
            <label>Currency
              <select name="currency" class="input">
                <option value="USD" selected>USD</option>
                <option value="EUR">EUR</option>
                <option value="GBP">GBP</option>
                <option value="CAD">CAD</option>
                <option value="MXN">MXN</option>
              </select>
            </label>
            <label>Linked CAD Project (optional)<input name="linked_cad_project" class="input" placeholder="examples/pump-mount"></label>
            <button type="submit" class="btn btn-primary">Create Blank Vault</button>
          </form>
        </div>
      </div>`
        : "";

    const walkthroughHtml = viewState.walkthroughLog.length
      ? `<details class="card" style="margin-bottom: var(--card-gap);">
           <summary class="card-header" style="cursor:pointer;display:flex;align-items:center;justify-content:space-between;list-style:none;">
             <strong>Live Walkthrough Execution Log</strong>
             <span style="display:inline-flex;gap:8px;align-items:center;">${badge(`${viewState.walkthroughLog.length} steps`, "pass")} <span class="muted" style="font-size:0.78rem;">click to expand</span></span>
           </summary>
           <div class="card-body mono" style="font-size:0.8rem;display:grid;grid-template-columns:repeat(auto-fit,minmax(260px,1fr));gap:4px;">
             ${viewState.walkthroughLog.map((line) => `<div>${esc(line)}</div>`).join("")}
           </div>
         </details>`
      : "";

    let bodyHtml = "";
    if (!snap) {
      bodyHtml = emptyState(
        "Start a Private Company Vault",
        "Create a blank SQLite company above or run the guided sample month to see live double-entry statements, bank reconciliation, and portable vault backups.",
      );
    } else {
      bodyHtml = `
        <div style="display:flex;flex-wrap:wrap;gap:8px;align-items:center;justify-content:space-between;margin-bottom:var(--card-gap);">
          <div style="display:flex;flex-wrap:wrap;gap:6px;">${tabsHtml}</div>
          <div style="display:flex;flex-wrap:wrap;gap:8px;align-items:center;font-size:0.85rem;">
            <label style="display:inline-flex;align-items:center;gap:4px;">From <input id="books-from" type="date" class="input" style="width:auto;" value="${esc(viewState.from)}"></label>
            <label style="display:inline-flex;align-items:center;gap:4px;">To <input id="books-to" type="date" class="input" style="width:auto;" value="${esc(viewState.to)}"></label>
            <select id="books-basis" class="input" style="width:auto;" aria-label="Statement focus">
              <option value="accrual" ${viewState.basis === "accrual" ? "selected" : ""}>Accrual Profit &amp; Loss</option>
              <option value="cash" ${viewState.basis === "cash" ? "selected" : ""}>Bank Activity Focus</option>
            </select>
          </div>
        </div>
        ${renderTabBody(snap, ccy)}
      `;
    }

    container.innerHTML = `
      <style>
        .books-shell form label {
          display: flex;
          flex-direction: column;
          gap: 4px;
          font-size: 11px;
          font-weight: 600;
          color: var(--fg-2);
          min-width: 0;
        }
        .books-shell .input {
          width: 100%;
          min-height: var(--input-h);
          background: var(--input-bg);
          color: var(--fg);
          border: 1px solid var(--line-strong);
          border-radius: var(--radius-sm);
          padding: 5px 8px;
          font-size: var(--table-fs);
          box-sizing: border-box;
        }
        .books-shell textarea.input {
          min-height: 76px;
          resize: vertical;
        }
        .books-shell .kpi-grid {
          grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
        }
        .books-shell .kpi-grid.books-kpi-6 {
          grid-template-columns: repeat(3, minmax(0, 1fr));
        }
        @media (max-width: 960px) {
          .books-shell .kpi-grid.books-kpi-6 {
            grid-template-columns: repeat(2, minmax(0, 1fr));
          }
        }
      </style>
      <div class="books-shell">
        ${providerBannerHtml}
        ${rbacWarn}
        ${noticeHtml}
        ${errHtml}
        ${createVaultHtml}
        ${walkthroughHtml}
        ${bodyHtml}
      </div>
    `;
  }

  function renderTabBody(snap, ccy) {
    switch (viewState.tab) {
      case "money_out":
        return renderMoneyOut(snap, ccy);
      case "money_in":
        return renderMoneyIn(snap, ccy);
      case "banking":
        return renderBanking(snap, ccy);
      case "builds_close":
        return renderBuildsAndClose(snap, ccy);
      case "review":
      default:
        return renderReview(snap, ccy);
    }
  }

  function renderReview(snap, ccy) {
    const st = snap.statements || {};
    const is = st.income_statement || {};
    const bs = st.balance_sheet || {};
    const cf = st.cash_flow || {};
    const bankAct = st.cash_basis_summary || {};
    const imbalZero = isZeroDec(st.ledger_imbalance);
    const stockUnits = snap.stock?.total_units ?? "0";
    const stockVal = snap.stock?.total_stock_value ?? "0.00";
    const openAp = snap.bills?.total_open_bills ?? "0.00";
    const openAr = snap.invoices?.total_open_invoices ?? "0.00";
    const bankEntries = Object.entries(cf.bank_account_balances || {});
    const accounts = snap.accounts || [];
    const acctNameByCode = new Map(accounts.map((a) => [a.code, a.name]));

    return `
      <div class="kpi-grid books-kpi-6" style="margin-bottom: var(--card-gap);">
        ${kpiCard({ label: "Checking Cash (1100)", value: fmtMoney(st.checking_balance, ccy), meta: `All bank accounts: ${fmtMoney(cf.ending_bank_cash, ccy)}` })}
        ${kpiCard({ label: "Inventory Value", value: fmtMoney(stockVal, ccy), meta: `${fmtQty(stockUnits, "units")} · GL ${snap.stock?.reconciles_to_gl ? "reconciled" : "mismatch"}`, badgeText: snap.stock?.reconciles_to_gl ? "GL tied" : "mismatch", badgeTone: snap.stock?.reconciles_to_gl ? "pass" : "danger" })}
        ${kpiCard({ label: "Sales Revenue", value: fmtMoney(is.total_revenue, ccy), meta: `COGS ${fmtMoney(is.total_cogs, ccy)} · Gross ${fmtMoney(is.gross_margin, ccy)}` })}
        ${kpiCard({ label: "Accrual Net Income", value: fmtMoney(is.net_income, ccy), meta: `Proc fees ${fmtMoney(st.processor_fees, ccy)} · Bank fees ${fmtMoney(st.bank_fees, ccy)}`, tone: toNum(is.net_income, 0) >= 0 ? "pass" : "danger" })}
        ${kpiCard({ label: "Total Assets", value: fmtMoney(bs.total_assets, ccy), meta: `Opening equity ${fmtMoney(st.opening_equity_balance, ccy)} · Tax payable ${fmtMoney(st.tax_payable_balance, ccy)}` })}
        ${kpiCard({ label: "Ledger Integrity", value: fmtMoney(st.ledger_imbalance, ccy), meta: `AP ${fmtMoney(openAp, ccy)} · AR ${fmtMoney(openAr, ccy)} · Card ${fmtMoney(st.card_balance, ccy)}`, badgeText: imbalZero ? "balanced" : "unbalanced", badgeTone: imbalZero ? "pass" : "danger" })}
      </div>

      <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(320px,1fr));gap:var(--card-gap);margin-bottom:var(--card-gap);">
        <div class="card">
          <div class="card-header"><strong>Accrual Income Statement (${esc(viewState.from)} → ${esc(viewState.to)})</strong> ${badge("Accrual", "info")}</div>
          <div class="card-body">
            <table class="data-table">
              <thead><tr><th>Line</th><th class="num">Amount</th></tr></thead>
              <tbody>
                <tr><td>Product &amp; Service Revenue</td><td class="num">${moneyCell(is.total_revenue, ccy)}</td></tr>
                <tr><td>Cost of Goods Sold (FIFO)</td><td class="num">${moneyCell(is.total_cogs, ccy)}</td></tr>
                <tr><td><strong>Gross Profit</strong></td><td class="num"><strong>${moneyCell(is.gross_margin, ccy)}</strong></td></tr>
                <tr><td>Payment Processing Fees (6200)</td><td class="num">${moneyCell(st.processor_fees, ccy)}</td></tr>
                <tr><td>Bank Service Fees (6210)</td><td class="num">${moneyCell(st.bank_fees, ccy)}</td></tr>
                <tr><td>Total Operating Expenses</td><td class="num">${moneyCell(is.total_operating_expenses, ccy)}</td></tr>
                <tr><td><strong>Accrual Net Income</strong></td><td class="num"><strong>${moneyCell(is.net_income, ccy)}</strong></td></tr>
              </tbody>
            </table>
            <div style="margin-top:12px;padding-top:10px;border-top:1px solid var(--line);">
              <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:6px;">
                <strong style="font-size:0.86rem;">Bank Activity (Excludes Opening Funding)</strong>
                ${badge("Cash Movement Only", "neutral")}
              </div>
              <table class="data-table">
                <tbody>
                  <tr><td>Bank Receipts</td><td class="num">${moneyCell(bankAct.cash_receipts_revenue, ccy)}</td></tr>
                  <tr><td>Bank Disbursements</td><td class="num">${moneyCell(bankAct.cash_disbursements_expense, ccy)}</td></tr>
                  <tr><td><strong>Net Cash Movement</strong></td><td class="num"><strong>${moneyCell(bankAct.net_cash_income, ccy)}</strong></td></tr>
                </tbody>
              </table>
              <div class="muted" style="font-size:0.78rem;margin-top:6px;">
                Bank activity tracks settled bank cash inflows minus outflows (excluding opening owner funding). It is not accrual profit or taxable cash earnings — differences include unsold stock (${moneyCell(stockVal, ccy)}) and unremitted sales tax (${moneyCell(st.tax_payable_balance, ccy)}).
              </div>
            </div>
          </div>
        </div>

        <div class="card">
          <div class="card-header"><strong>Balance Sheet &amp; Multi-Bank Cash Flow</strong> ${badge(bs.is_balanced ? "balanced" : "unbalanced", bs.is_balanced ? "pass" : "danger")}</div>
          <div class="card-body">
            <table class="data-table">
              <thead><tr><th>Account / Bucket</th><th class="num">Balance</th></tr></thead>
              <tbody>
                <tr><td>Checking (1100)</td><td class="num">${moneyCell(st.checking_balance, ccy)}</td></tr>
                <tr><td>Processor Clearing (1150)</td><td class="num">${moneyCell(st.processor_balance, ccy)}</td></tr>
                <tr><td>Accounts Receivable (1200)</td><td class="num">${moneyCell(openAr, ccy)}</td></tr>
                <tr><td>Inventory (1300–1320)</td><td class="num">${moneyCell(stockVal, ccy)}</td></tr>
                <tr><td><strong>Total Assets</strong></td><td class="num"><strong>${moneyCell(bs.total_assets, ccy)}</strong></td></tr>
                <tr><td>Credit Card (2050)</td><td class="num">${moneyCell(st.card_balance, ccy)}</td></tr>
                <tr><td>Accounts Payable (2100) / Receipt Clearing (2110)</td><td class="num">${moneyCell(openAp, ccy)} / ${moneyCell(st.receipt_clearing_balance, ccy)}</td></tr>
                <tr><td>Sales Tax Payable (2200)</td><td class="num">${moneyCell(st.tax_payable_balance, ccy)}</td></tr>
                <tr><td>Opening Equity (3000)</td><td class="num">${moneyCell(st.opening_equity_balance, ccy)}</td></tr>
              </tbody>
            </table>
            <div style="margin-top:12px;">
              <div style="display:flex;justify-content:space-between;align-items:center;">
                <strong style="font-size:0.85rem;">Multi-Bank Cash Flow</strong>
                ${badge(cf.reconciles_to_gl ? "Cash == GL" : "Cash mismatch", cf.reconciles_to_gl ? "pass" : "danger")}
              </div>
              <div class="muted" style="font-size:0.8rem;margin:4px 0;">
                Beginning ${moneyCell(cf.beginning_bank_cash, ccy)} · Net Change ${moneyCell(cf.net_change_in_cash, ccy)} · Ending ${moneyCell(cf.ending_bank_cash, ccy)}
              </div>
              ${
                bankEntries.length
                  ? `<table class="data-table" style="margin-top:4px;">
                       <thead><tr><th>Bank Account</th><th class="num">Ending Balance</th></tr></thead>
                       <tbody>
                         ${bankEntries
                           .map(
                             ([code, bal]) => `<tr>
                               <td><span class="mono">${esc(code)}</span> ${esc(acctNameByCode.get(code) || "Bank")}</td>
                               <td class="num">${moneyCell(bal, ccy)}</td>
                             </tr>`,
                           )
                           .join("")}
                       </tbody>
                     </table>`
                  : ""
              }
            </div>
          </div>
        </div>
      </div>

      <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(320px,1fr));gap:var(--card-gap);">
        <div class="card">
          <div class="card-header"><strong>Opening Balances &amp; Bank / Card Transfers</strong></div>
          <div class="card-body" style="display:flex;flex-direction:column;gap:14px;">
            <form id="books-opening-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(120px,1fr));gap:8px;align-items:end;">
              <label>Entry ID<input name="entry_id" class="input" value="OPEN-1" required></label>
              <label>Date<input name="date" type="date" class="input" value="${esc(viewState.from)}" required></label>
              <label>Checking Cash (1100)<input name="amount" class="input mono" value="1000.00" required></label>
              <button type="submit" class="btn btn-primary btn-sm">Record Opening Cash</button>
            </form>
            <form id="books-transfer-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(115px,1fr));gap:8px;align-items:end;">
              <label>Transfer ID<input name="transfer_id" class="input" placeholder="XFER-1" required></label>
              <label>Date<input name="date" type="date" class="input" value="${esc(viewState.to)}" required></label>
              <label>From Acct<input name="from_account" class="input mono" value="1100" required></label>
              <label>To Acct<input name="to_account" class="input mono" value="2050" required></label>
              <label>Amount<input name="amount" class="input mono" placeholder="300.00" required></label>
              <button type="submit" class="btn btn-subtle btn-sm">Post Transfer</button>
            </form>
          </div>
        </div>

        <div class="card">
          <div class="card-header"><strong>Custom Chart of Accounts</strong> ${badge(`${accounts.length} accounts`, "neutral")}</div>
          <div class="card-body">
            <form id="books-create-account-form" style="display:grid;grid-template-columns:90px 1fr 110px 110px auto;gap:8px;align-items:end;margin-bottom:10px;">
              <label>Code<input name="code" class="input mono" placeholder="6450" required></label>
              <label>Name<input name="name" class="input" placeholder="Shop Rent" required></label>
              <label>Type
                <select name="account_type" class="input">
                  <option value="Expense">Expense</option>
                  <option value="Asset">Asset</option>
                  <option value="Liability">Liability</option>
                  <option value="Revenue">Revenue</option>
                  <option value="Equity">Equity</option>
                </select>
              </label>
              <label>Role
                <select name="role" class="input">
                  <option value="Expense">Expense</option>
                  <option value="Bank">Bank</option>
                  <option value="CreditCard">CreditCard</option>
                  <option value="Revenue">Revenue</option>
                  <option value="Other">Other</option>
                </select>
              </label>
              <button type="submit" class="btn btn-primary btn-sm">Add</button>
            </form>
            <div style="max-height:220px;overflow:auto;">
              <table class="data-table">
                <thead><tr><th>Code</th><th>Name</th><th>Type</th><th>Status</th><th></th></tr></thead>
                <tbody>
                  ${accounts
                    .map(
                      (a) => `<tr>
                        <td class="mono">${esc(a.code)}</td>
                        <td>${esc(a.name)}</td>
                        <td>${esc(a.account_type)}</td>
                        <td>${badge(a.active ? "active" : "inactive", a.active ? "pass" : "warn")}</td>
                        <td>
                          <button type="button" class="btn btn-subtle btn-sm" data-toggle-acct="${esc(a.code)}" data-active="${a.active ? "false" : "true"}">
                            ${a.active ? "Deactivate" : "Reactivate"}
                          </button>
                        </td>
                      </tr>`,
                    )
                    .join("")}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      </div>
    `;
  }

  function renderMoneyOut(snap, ccy) {
    const pos = snap.pos || [];
    const billsReport = snap.bills || { bills: [] };
    const bills = billsReport.bills || [];
    const receipts = snap.receipts || [];

    return `
      <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(340px,1fr));gap:var(--card-gap);margin-bottom:var(--card-gap);">
        <div class="card">
          <div class="card-header"><strong>Purchase Orders &amp; FIFO Receiving</strong></div>
          <div class="card-body" style="display:flex;flex-direction:column;gap:12px;">
            <form id="books-po-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(120px,1fr));gap:8px;align-items:end;">
              <label>PO ID<input name="po_id" class="input mono" placeholder="PO1" required></label>
              <label>Date<input name="date" type="date" class="input" value="${esc(viewState.from)}" required></label>
              <label>Vendor ID<input name="vendor_id" class="input" value="V-PUMP" required></label>
              <label>Vendor Name<input name="vendor_name" class="input" value="Pump Parts Co." required></label>
              <label>Part ID<input name="part_id" class="input mono" value="PUMP-A" required></label>
              <label>Qty<input name="quantity" class="input mono" value="12" required></label>
              <label>Unit Price<input name="unit_price" class="input mono" value="25.00" required></label>
              <button type="submit" class="btn btn-primary btn-sm">Create PO</button>
            </form>
            <form id="books-receive-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(115px,1fr));gap:8px;align-items:end;">
              <label>Receipt ID<input name="receipt_id" class="input mono" placeholder="REC1" required></label>
              <label>PO ID<input name="po_id" class="input mono" value="${esc(pos[0]?.po_id || "PO1")}" required></label>
              <label>Date<input name="date" type="date" class="input" value="${esc(viewState.from)}" required></label>
              <label>Lot ID<input name="lot_id" class="input mono" value="LOT1" required></label>
              <label>Qty<input name="quantity" class="input mono" value="12" required></label>
              <button type="submit" class="btn btn-subtle btn-sm">Receive Stock</button>
            </form>
            <table class="data-table">
              <thead><tr><th>PO</th><th>Vendor</th><th>Part</th><th class="num">Recv / Ord</th><th class="num">Total</th><th>Status</th></tr></thead>
              <tbody>
                ${
                  pos.length
                    ? pos
                        .map(
                          (p) => `<tr>
                            <td class="mono">${esc(p.po_id)}</td>
                            <td>${esc(p.vendor_name)}</td>
                            <td class="mono">${esc(p.part_id)}</td>
                            <td class="num mono">${esc(fmtQty(p.received_qty))} / ${esc(fmtQty(p.quantity))}</td>
                            <td class="num">${moneyCell(p.total_amount, ccy)}</td>
                            <td>${badge(p.status, booksTone(p.status))}</td>
                          </tr>`,
                        )
                        .join("")
                    : `<tr><td colspan="6" class="muted">No purchase orders yet.</td></tr>`
                }
              </tbody>
            </table>
          </div>
        </div>

        <div class="card">
          <div class="card-header">
            <strong>Vendor Bills (AP 2100)</strong>
            ${badge(billsReport.reconciles_to_gl ? "AP == GL 2100" : "AP mismatch", billsReport.reconciles_to_gl ? "pass" : "danger")}
          </div>
          <div class="card-body" style="display:flex;flex-direction:column;gap:12px;">
            <form id="books-bill-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(120px,1fr));gap:8px;align-items:end;">
              <label>Bill ID<input name="bill_id" class="input mono" placeholder="BILL1" required></label>
              <label>Date<input name="date" type="date" class="input" value="${esc(viewState.from)}" required></label>
              <label>Vendor ID<input name="vendor_id" class="input" value="V-PUMP" required></label>
              <label>Vendor Name<input name="vendor_name" class="input" value="Pump Parts Co." required></label>
              <label>Printed Ref<input name="printed_reference" class="input mono" placeholder="INV-2026-001" required></label>
              <label>Receipt ID (or blank)<input name="receipt_id" class="input mono" placeholder="REC1"></label>
              <label>Expense Acct (if no rec)<input name="offset_account" class="input mono" placeholder="6320"></label>
              <label>Amount<input name="amount" class="input mono" placeholder="300.00" required></label>
              <button type="submit" class="btn btn-primary btn-sm">Record Bill</button>
            </form>
            <table class="data-table">
              <thead><tr><th>Ref / Vendor</th><th class="num">Total</th><th class="num">Open</th><th>Status</th><th>Pay</th></tr></thead>
              <tbody>
                ${
                  bills.length
                    ? bills
                        .map(
                          (b) => `<tr>
                            <td><div class="mono">${esc(b.printed_reference || b.bill_id)}</div><div class="muted" style="font-size:0.78rem;">${esc(b.vendor_name)} (${esc(b.vendor_id)})</div></td>
                            <td class="num">${moneyCell(b.amount, ccy)}</td>
                            <td class="num">${moneyCell(b.open_amount, ccy)}</td>
                            <td>${badge(b.status, booksTone(b.status))}</td>
                            <td>
                              ${
                                toNum(b.open_amount, 0) > 0
                                  ? `<button type="button" class="btn btn-subtle btn-sm" data-pay-bill="${esc(b.internal_bill_id || b.bill_id)}" data-vendor="${esc(b.vendor_id)}" data-amount="${esc(b.open_amount)}" data-acct="1100">Bank</button>
                                     <button type="button" class="btn btn-subtle btn-sm" data-pay-bill="${esc(b.internal_bill_id || b.bill_id)}" data-vendor="${esc(b.vendor_id)}" data-amount="${esc(b.open_amount)}" data-acct="2050">Card</button>`
                                  : "—"
                              }
                            </td>
                          </tr>`,
                        )
                        .join("")
                    : `<tr><td colspan="5" class="muted">No vendor bills recorded.</td></tr>`
                }
              </tbody>
            </table>
          </div>
        </div>
      </div>

      <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(340px,1fr));gap:var(--card-gap);">
        <div class="card">
          <div class="card-header"><strong>Receipt Capture &amp; Local OCR Review</strong> ${badge("Local Extractor", "pass")}</div>
          <div class="card-body" style="display:flex;flex-direction:column;gap:10px;">
            <form id="books-receipt-form" style="display:flex;flex-direction:column;gap:8px;">
              <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
                <label>Filename<input name="filename" class="input" value="hardware-receipt.txt" required></label>
                <label>Or Upload File<input id="books-receipt-file" type="file" class="input"></label>
              </div>
              <label>Receipt Text / OCR Extract
                <textarea name="raw_text" class="input mono" rows="3" placeholder="Vendor: Hardware Supply Co.&#10;Date: 2026-06-14&#10;Subtotal: 80.00&#10;Tax: 6.40&#10;Total: 86.40"></textarea>
              </label>
              <div><button type="submit" class="btn btn-primary btn-sm">Capture &amp; Extract Receipt</button></div>
            </form>
            <table class="data-table">
              <thead><tr><th>Receipt</th><th>Extracted</th><th>Suggested</th><th>Status</th><th>Action</th></tr></thead>
              <tbody>
                ${
                  receipts.length
                    ? receipts
                        .map(
                          (r) => `<tr>
                            <td>
                              <a class="mono" target="_blank" rel="noopener" href="${esc(api.booksAttachmentUrl(viewState.vault, r.attachment_id))}">${esc(r.filename)}</a>
                              ${r.duplicate_of_receipt_id ? badge("dup sha256", "warn") : ""}
                            </td>
                            <td>${esc(r.extracted?.vendor || "—")} · ${moneyCell(r.extracted?.total, ccy)}</td>
                            <td class="mono">${esc(r.extracted?.suggested_category || "6320")}</td>
                            <td>${badge(r.status, booksTone(r.status))}</td>
                            <td>
                              ${
                                r.status !== "approved"
                                  ? `<button type="button" class="btn btn-primary btn-sm" data-approve-receipt="${esc(r.receipt_id)}" data-cat="${esc(r.extracted?.suggested_category || "6320")}" data-amt="${esc(r.extracted?.total || "10.00")}">Approve &amp; Post</button>`
                                  : `<span class="mono muted">${esc(r.linked_journal_id || "linked")}</span>`
                              }
                            </td>
                          </tr>`,
                        )
                        .join("")
                    : `<tr><td colspan="5" class="muted">No receipts captured yet.</td></tr>`
                }
              </tbody>
            </table>
          </div>
        </div>

        <div class="card">
          <div class="card-header"><strong>External Payroll Register Import</strong> ${badge("External Provider Boundary", "info")}</div>
          <div class="card-body">
            <p class="muted" style="font-size:0.84rem;margin-top:0;">
              Gross wages, employer taxes, and withholdings are imported from your external payroll provider register (no live tax filings or direct-deposit runs).
            </p>
            <form id="books-payroll-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(120px,1fr));gap:8px;align-items:end;">
              <label>Batch ID<input name="batch_id" class="input mono" value="PR-2026-06" required></label>
              <label>Pay Date<input name="posting_date" type="date" class="input" value="${esc(viewState.to)}" required></label>
              <label>Gross Wages<input name="gross_wages" class="input mono" value="2000.00" required></label>
              <label>Employer Tax<input name="employer_taxes" class="input mono" value="180.00" required></label>
              <label>Withholdings<input name="employee_withholdings" class="input mono" value="320.00" required></label>
              <button type="submit" class="btn btn-primary btn-sm">Import Payroll</button>
            </form>
            ${
              viewState.lastPayroll
                ? `<div class="banner banner-info" style="margin-top:10px;">
                     <div>Payroll <strong>${esc(viewState.lastPayroll.batch_id)}</strong> (${esc(viewState.lastPayroll.provider_name)}): Net Pay ${moneyCell(viewState.lastPayroll.total_net_pay, ccy)} · Tax Remittance ${moneyCell(viewState.lastPayroll.total_tax_remittance, ccy)}</div>
                     <button type="button" class="btn btn-subtle btn-sm" data-reverse-payroll="${esc(viewState.lastPayroll.batch_id)}">Reverse Batch</button>
                   </div>`
                : ""
            }
          </div>
        </div>
      </div>
    `;
  }

  function renderMoneyIn(snap, ccy) {
    const invReport = snap.invoices || { invoices: [] };
    const invoices = invReport.invoices || [];
    const estimates = snap.estimates || [];

    return `
      <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(340px,1fr));gap:var(--card-gap);margin-bottom:var(--card-gap);">
        <div class="card">
          <div class="card-header">
            <strong>Customer Invoices &amp; Domestic PDF</strong>
            ${badge(invReport.reconciles_to_gl ? "AR == GL 1200" : "AR mismatch", invReport.reconciles_to_gl ? "pass" : "danger")}
          </div>
          <div class="card-body" style="display:flex;flex-direction:column;gap:12px;">
            <form id="books-invoice-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(120px,1fr));gap:8px;align-items:end;">
              <label>Invoice ID<input name="invoice_id" class="input mono" placeholder="INV1" required></label>
              <label>Date<input name="date" type="date" class="input" value="${esc(viewState.to)}" required></label>
              <label>Customer<input name="customer_name" class="input" value="Riverworks Lab" required></label>
              <label>Description<input name="description" class="input" value="Pump Mount Assembly" required></label>
              <label>Qty<input name="quantity" class="input mono" value="8" required></label>
              <label>Unit Price<input name="unit_price" class="input mono" value="75.00" required></label>
              <label>Sales Tax<input name="tax_amount" class="input mono" value="48.00"></label>
              <label style="display:inline-flex;align-items:center;gap:6px;"><input type="checkbox" name="is_service"> Service Line</label>
              <button type="submit" class="btn btn-primary btn-sm">Create Invoice</button>
            </form>
            <table class="data-table">
              <thead><tr><th>Invoice / Customer</th><th class="num">Total</th><th class="num">Open</th><th>Status</th><th>Actions</th></tr></thead>
              <tbody>
                ${
                  invoices.length
                    ? invoices
                        .map(
                          (inv) => `<tr>
                            <td><div class="mono">${esc(inv.invoice_id)}</div><div class="muted" style="font-size:0.78rem;">${esc(inv.customer_name)}</div></td>
                            <td class="num">${moneyCell(inv.grand_total, ccy)}</td>
                            <td class="num">${moneyCell(inv.open_amount, ccy)}</td>
                            <td>${badge(inv.status, booksTone(inv.status))}</td>
                            <td style="display:flex;gap:4px;flex-wrap:wrap;">
                              <a class="btn btn-subtle btn-sm" target="_blank" rel="noopener" href="${esc(api.booksInvoicePdfUrl(viewState.vault, inv.invoice_id))}">PDF</a>
                              <button type="button" class="btn btn-subtle btn-sm" data-pay-link="${esc(inv.invoice_id)}">Test Link</button>
                              ${
                                toNum(inv.open_amount, 0) > 0
                                  ? `<button type="button" class="btn btn-primary btn-sm" data-collect-inv="${esc(inv.invoice_id)}" data-amount="${esc(inv.open_amount)}">Collect (1150)</button>`
                                  : ""
                              }
                            </td>
                          </tr>`,
                        )
                        .join("")
                    : `<tr><td colspan="5" class="muted">No customer invoices yet.</td></tr>`
                }
              </tbody>
            </table>
          </div>
        </div>

        <div class="card">
          <div class="card-header"><strong>Processor Payouts &amp; Storefront Settlement</strong> ${badge("Sandbox / Local", "info")}</div>
          <div class="card-body" style="display:flex;flex-direction:column;gap:12px;">
            <form id="books-payout-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(120px,1fr));gap:8px;align-items:end;">
              <label>Payout ID<input name="payout_id" class="input mono" placeholder="DEP1" required></label>
              <label>Date<input name="date" type="date" class="input" value="${esc(viewState.to)}" required></label>
              <label>Gross<input name="gross_collected" class="input mono" value="648.00" required></label>
              <label>Fee (6200)<input name="fee_amount" class="input mono" value="18.00" required></label>
              <label>Net Deposit (1100)<input name="net_deposit" class="input mono" value="630.00" required></label>
              <button type="submit" class="btn btn-primary btn-sm">Record Payout</button>
            </form>
            <div style="border-top:1px solid var(--line);padding-top:10px;">
              <strong style="font-size:0.86rem;">Synthetic Grouped Storefront Payout ($24 + $36 + $24 − $24 refund − $3 fee = $57)</strong>
              <div style="margin-top:6px;">
                <button type="button" id="books-grouped-payout-btn" class="btn btn-subtle btn-sm">Post Grouped Payout (Idempotent)</button>
              </div>
            </div>
            <div style="border-top:1px solid var(--line);padding-top:10px;">
              <strong style="font-size:0.86rem;">Bounded US Sales Tax Estimator</strong>
              <form id="books-tax-quote-form" style="display:flex;gap:8px;flex-wrap:wrap;margin-top:6px;align-items:end;">
                <label>State<input name="ship_to_state" class="input mono" style="width:60px;" value="NE" required></label>
                <label>City<input name="ship_to_city" class="input" style="width:95px;" value="Omaha" required></label>
                <label>ZIP<input name="ship_to_postal_code" class="input mono" style="width:76px;" value="68102" required></label>
                <label>Subtotal<input name="subtotal" class="input mono" style="width:95px;" value="600.00" required></label>
                <button type="submit" class="btn btn-subtle btn-sm">Estimate Tax</button>
              </form>
              ${
                viewState.taxQuote
                  ? `<div style="margin-top:8px;font-size:0.83rem;">
                       ${badge(viewState.taxQuote.supported ? "supported" : "unsupported", viewState.taxQuote.supported ? "pass" : "warn")}
                       ${esc(viewState.taxQuote.jurisdiction)}: Tax <strong>${moneyCell(viewState.taxQuote.tax_total, ccy)}</strong>
                       (${esc(viewState.taxQuote.filing_status)})
                       ${viewState.taxQuote.exempt_or_unsupported_reason ? ` — <span class="muted">${esc(viewState.taxQuote.exempt_or_unsupported_reason)}</span>` : ""}
                     </div>`
                  : ""
              }
            </div>
          </div>
        </div>
      </div>

      <div class="card">
        <div class="card-header"><strong>Estimates &amp; Non-Inventory Services</strong></div>
        <div class="card-body">
          <form id="books-estimate-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(125px,1fr));gap:8px;align-items:end;margin-bottom:10px;">
            <label>Estimate ID<input name="estimate_id" class="input mono" placeholder="EST-1" required></label>
            <label>Date<input name="date" type="date" class="input" value="${esc(viewState.from)}" required></label>
            <label>Customer<input name="customer_name" class="input" value="Northside Prototyping" required></label>
            <label>Service Desc<input name="description" class="input" value="CAD Fixture Design" required></label>
            <label>Amount<input name="unit_price" class="input mono" value="450.00" required></label>
            <button type="submit" class="btn btn-primary btn-sm">Create Estimate</button>
          </form>
          <table class="data-table">
            <thead><tr><th>Estimate</th><th>Customer</th><th class="num">Total</th><th>Status</th></tr></thead>
            <tbody>
              ${
                estimates.length
                  ? estimates
                      .map(
                        (e) => `<tr>
                          <td class="mono">${esc(e.estimate_id)}</td>
                          <td>${esc(e.customer_name)}</td>
                          <td class="num">${moneyCell(e.total, ccy)}</td>
                          <td>${badge(e.status, booksTone(e.status))}</td>
                        </tr>`,
                      )
                      .join("")
                  : `<tr><td colspan="4" class="muted">No customer estimates yet.</td></tr>`
              }
            </tbody>
          </table>
        </div>
      </div>
    `;
  }

  function renderBanking(snap, ccy) {
    const rec = snap.reconcile || {};
    const lines = snap.stmtLines || [];
    const outstanding = Array.isArray(rec.outstanding_book_items) ? rec.outstanding_book_items : [];
    const bankAccounts = (snap.accounts || []).filter(
      (a) => a.role === "Bank" || a.role === "CreditCard" || a.code === "1100" || a.code === "2050",
    );

    const missingStmtExplanation =
      rec.status === "missing_statement"
        ? banner({
            tone: "warn",
            title: "Incomplete — Statement Missing for This Period",
            message: `No bank or card statement covering cutoff ${viewState.to} has been imported for account ${viewState.bankAccount} yet. Import a CSV, OFX, or sandbox statement below so every book entry can be verified against independent bank evidence before locking or closing.`,
          })
        : "";

    return `
      <div class="card" style="margin-bottom: var(--card-gap);">
        <div class="card-header" style="display:flex;flex-wrap:wrap;gap:10px;align-items:center;justify-content:space-between;">
          <div style="display:flex;gap:8px;align-items:center;">
            <strong>Account Reconciliation</strong>
            <select id="books-bank-account" class="input" style="width:auto;">
              ${bankAccounts
                .map(
                  (a) =>
                    `<option value="${esc(a.code)}" ${a.code === viewState.bankAccount ? "selected" : ""}>${esc(a.code)} · ${esc(a.name)}</option>`,
                )
                .join("")}
            </select>
            ${badge(humanStatusLabel(rec.status), booksTone(rec.status))}
          </div>
          <div style="display:flex;gap:6px;">
            ${
              rec.is_reconciled && !rec.closed_reconciliation_id
                ? `<button type="button" id="books-lock-reconcile" class="btn btn-primary btn-sm">Complete &amp; Lock Reconciliation</button>`
                : ""
            }
            ${
              rec.closed_reconciliation_id
                ? `<button type="button" id="books-reopen-reconcile" class="btn btn-subtle btn-sm" data-rec-id="${esc(rec.closed_reconciliation_id)}">Reopen (Audited)</button>`
                : ""
            }
          </div>
        </div>
        <div class="card-body">
          ${missingStmtExplanation}
          <div class="kpi-grid" style="${missingStmtExplanation ? "margin-top:10px;" : ""}">
            ${kpiCard({ label: "Statement Opening", value: fmtMoney(rec.statement_opening, ccy) })}
            ${kpiCard({ label: "Statement Closing", value: fmtMoney(rec.statement_closing, ccy) })}
            ${kpiCard({ label: "Books Balance", value: fmtMoney(rec.books_balance, ccy), meta: `Cleared: ${fmtMoney(rec.cleared_balance, ccy)}` })}
            ${kpiCard({
              label: "Books − Statement",
              value: fmtMoney(rec.books_minus_statement, ccy),
              badgeText:
                rec.status === "missing_statement"
                  ? "awaiting statement"
                  : isZeroDec(rec.reconciliation_difference)
                    ? "0.00 diff"
                    : `diff ${fmtMoney(rec.reconciliation_difference, ccy)}`,
              badgeTone:
                rec.status === "missing_statement"
                  ? "warn"
                  : isZeroDec(rec.reconciliation_difference)
                    ? "pass"
                    : "danger",
            })}
          </div>
          ${
            Array.isArray(rec.modified_cleared_warnings) && rec.modified_cleared_warnings.length
              ? `<div style="margin-top:10px;">${banner({ tone: "danger", title: "Modified Cleared Item Warning", message: rec.modified_cleared_warnings.join(" · ") })}</div>`
              : ""
          }
          ${
            outstanding.length
              ? `<div style="margin-top:12px;">
                   <strong style="font-size:0.85rem;">Outstanding Book Entries Not Yet Matched on Statement (${outstanding.length})</strong>
                   <div class="muted" style="font-size:0.78rem;margin-bottom:6px;">
                     These entries are recorded in your books on or before ${esc(viewState.to)} but have not yet matched an imported statement line (e.g. in-transit deposit/payment or awaiting statement import).
                   </div>
                   <table class="data-table">
                     <thead><tr><th>Date</th><th>Journal</th><th>Reference / Memo</th><th class="num">Account Impact</th></tr></thead>
                     <tbody>
                       ${outstanding
                         .map(
                           (it) => `<tr>
                             <td class="mono">${esc(it.posting_date)}</td>
                             <td class="mono">${esc(it.journal_entry_id)}</td>
                             <td>${esc(it.reference)} · <span class="muted">${esc(it.memo)}</span></td>
                             <td class="num">${moneyCell(it.signed_impact, ccy)}</td>
                           </tr>`,
                         )
                         .join("")}
                     </tbody>
                   </table>
                 </div>`
              : ""
          }
        </div>
      </div>

      <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(340px,1fr));gap:var(--card-gap);">
        <div class="card">
          <div class="card-header"><strong>Import Statement / Feed (CSV, OFX, Plaid-Sandbox)</strong> ${badge("Idempotent", "pass")}</div>
          <div class="card-body">
            <form id="books-import-stmt-form" style="display:flex;flex-direction:column;gap:8px;">
              <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(110px,1fr));gap:8px;">
                <label>Format
                  <select name="format" class="input">
                    <option value="csv">CSV</option>
                    <option value="ofx">OFX / QFX</option>
                    <option value="plaid_sandbox_fixture">Plaid Sandbox JSON</option>
                  </select>
                </label>
                <label>Opening<input name="opening_balance" class="input mono" value="${viewState.bankAccount === "2050" ? "0.00" : "1000.00"}" required></label>
                <label>Closing<input name="closing_balance" class="input mono" value="${viewState.bankAccount === "2050" ? "0.00" : "1325.00"}" required></label>
                <label>Period End<input name="period_end" type="date" class="input" value="${esc(viewState.to)}" required></label>
              </div>
              <label>Statement Content (re-importing exact file safely skips duplicates)
                <textarea name="raw_content" class="input mono" rows="4">${esc(viewState.bankAccount === "2050" ? PUMP_SHOP_CARD_CSV : PUMP_SHOP_CHECKING_CSV)}</textarea>
              </label>
              <div><button type="submit" class="btn btn-primary btn-sm">Import Statement</button></div>
            </form>
          </div>
        </div>

        <div class="card">
          <div class="card-header"><strong>Imported Statement Lines (${lines.length})</strong></div>
          <div class="card-body">
            <table class="data-table">
              <thead><tr><th>Date / Ref</th><th>Description</th><th class="num">Amount</th><th>Status</th><th>Match / Post</th></tr></thead>
              <tbody>
                ${
                  lines.length
                    ? lines
                        .map((l) => {
                          const cand = l.suggested_matches?.[0];
                          const attId = l.source_attachment_id || l.attachment_id;
                          let actionHtml = `<span class="mono muted">${esc(l.matched_journal_id || "—")}</span>`;
                          if (l.status === "unmatched") {
                            actionHtml = cand
                              ? `<button type="button" class="btn btn-primary btn-sm" data-match-line="${esc(l.line_id)}" data-je="${esc(cand.journal_entry_id)}">Match ${esc(cand.reference || cand.journal_entry_id)}</button>`
                              : `<button type="button" class="btn btn-subtle btn-sm" data-post-line="${esc(l.line_id)}" data-cat="6210">Post Fee (6210) &amp; Match</button>`;
                          }
                          return `<tr>
                            <td class="mono">${esc(l.date)}<div class="muted" style="font-size:0.75rem;">${esc(l.external_id || "")}</div></td>
                            <td>
                              ${esc(l.description)}
                              ${attId ? ` <a style="font-size:0.75rem;" target="_blank" rel="noopener" href="${esc(api.booksAttachmentUrl(viewState.vault, attId))}">source</a>` : ""}
                            </td>
                            <td class="num">${moneyCell(l.amount, ccy)}</td>
                            <td>${badge(l.status, booksTone(l.status))}</td>
                            <td>${actionHtml}</td>
                          </tr>`;
                        })
                        .join("")
                    : `<tr><td colspan="5" class="muted">Import a CSV, OFX, or Plaid-sandbox feed to match lines against your books.</td></tr>`
                }
              </tbody>
            </table>
          </div>
        </div>
      </div>
    `;
  }

  function renderBuildsAndClose(snap, ccy) {
    const builds = snap.builds || [];
    const positions = snap.stock?.positions || [];
    const quotes = snap.quotes || [];

    return `
      <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(340px,1fr));gap:var(--card-gap);margin-bottom:var(--card-gap);">
        <div class="card">
          <div class="card-header"><strong>Builds &amp; Serialized Stock (FIFO)</strong> ${badge(snap.stock?.reconciles_to_gl ? "Stock == GL" : "mismatch", snap.stock?.reconciles_to_gl ? "pass" : "danger")}</div>
          <div class="card-body">
            <table class="data-table" style="margin-bottom:10px;">
              <thead><tr><th>Work Order</th><th>Part / Rev</th><th class="num">Units</th><th class="num">Actual Unit Cost</th><th>Serials</th></tr></thead>
              <tbody>
                ${
                  builds.length
                    ? builds
                        .map(
                          (b) => `<tr>
                            <td class="mono">${esc(b.work_order_id)}</td>
                            <td class="mono">${esc(b.finished_part)} (${esc(b.revision)})</td>
                            <td class="num mono">${esc(fmtQty(b.units_built))}</td>
                            <td class="num">${moneyCell(b.actual_unit_cost, ccy)}</td>
                            <td class="mono" style="font-size:0.78rem;">${esc((b.serials || []).join(", "))}</td>
                          </tr>`,
                        )
                        .join("")
                    : `<tr><td colspan="5" class="muted">No builds recorded yet.</td></tr>`
                }
              </tbody>
            </table>
            <table class="data-table">
              <thead><tr><th>On-Hand Part</th><th>Class / Lot</th><th class="num">Qty</th><th class="num">FIFO Value</th></tr></thead>
              <tbody>
                ${
                  positions.length
                    ? positions
                        .map(
                          (p) => `<tr>
                            <td class="mono">${esc(p.part_id)}</td>
                            <td class="mono">${esc(p.inventory_class)} ${p.lot_id ? `· ${esc(p.lot_id)}` : ""}</td>
                            <td class="num mono">${esc(fmtQty(p.on_hand))}</td>
                            <td class="num">${moneyCell(p.total_value, ccy)}</td>
                          </tr>`,
                        )
                        .join("")
                    : `<tr><td colspan="4" class="muted">Zero stock on hand as of ${esc(viewState.to)}.</td></tr>`
                }
              </tbody>
            </table>
          </div>
        </div>

        <div class="card">
          <div class="card-header"><strong>Isolated Future Supplier Quote (Non-GL)</strong> ${badge("Zero Prior-Month Change", "pass")}</div>
          <div class="card-body">
            <form id="books-quote-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(120px,1fr));gap:8px;align-items:end;margin-bottom:10px;">
              <label>Quote Date<input name="date" type="date" class="input" value="2026-07-01" required></label>
              <label>Baseline WO<input name="baseline_work_order_id" class="input mono" value="${esc(builds[0]?.work_order_id || "WO1")}" required></label>
              <label>Proposed Rev<input name="proposed_revision" class="input mono" value="R2" required></label>
              <label>Proposed Part<input name="proposed_part_id" class="input mono" value="PUMP-B" required></label>
              <label>Next Run Units<input name="planned_units" class="input mono" value="8" required></label>
              <label>Quoted Unit Cost<input name="proposed_unit_price" class="input mono" value="22.00" required></label>
              <button type="submit" class="btn btn-primary btn-sm">Compare Quote</button>
            </form>
            ${
              quotes.length
                ? quotes
                    .map(
                      (q) => `<div class="banner banner-info" style="margin-bottom:8px;">
                        <div>
                          <strong>${esc(q.proposed_revision)} (${esc(q.proposed_part_id)}) on ${esc(q.date)}</strong>:
                          Actual ${moneyCell(q.baseline_actual_unit_cost, ccy)} → Quoted ${moneyCell(q.proposed_unit_price, ccy)} × ${esc(fmtQty(q.planned_units))} =
                          <strong>${moneyCell(q.possible_savings, ccy)} possible savings on next run only</strong>
                          ${badge(isZeroDec(q.change_to_historical_profit) ? "Prior Profit Unchanged ($0.00)" : "Check", isZeroDec(q.change_to_historical_profit) ? "pass" : "danger")}
                          <div class="muted" style="font-size:0.8rem;margin-top:4px;">Uncertainties: ${esc((q.uncertainties || []).join(" · "))}</div>
                        </div>
                      </div>`,
                    )
                    .join("")
                : `<div class="muted" style="font-size:0.85rem;">Compare a candidate revision quote against actual build costs without touching historical GL profit.</div>`
            }
          </div>
        </div>
      </div>

      <div class="card">
        <div class="card-header"><strong>Month Close, Accountant Package &amp; Portable Vault Restore</strong></div>
        <div class="card-body" style="display:flex;flex-wrap:wrap;gap:12px;align-items:center;justify-content:space-between;">
          <div style="display:flex;flex-wrap:wrap;gap:8px;align-items:center;">
            <button type="button" id="books-close-month-btn" class="btn btn-primary btn-sm">Close Month (${esc(viewState.to.slice(0, 7))})</button>
            <button type="button" id="books-export-acct-btn" class="btn btn-subtle btn-sm">Export Accountant Package</button>
            <button type="button" id="books-export-restore-btn" class="btn btn-subtle btn-sm">Backup &amp; Verify Restore in Fresh Vault</button>
            <a class="btn btn-subtle btn-sm" href="${esc(api.booksVaultDownloadUrl(viewState.vault))}" download>Download .tar.gz Backup</a>
          </div>
          ${
            viewState.lastExport
              ? `<div class="mono muted" style="font-size:0.8rem;">Exported: ${esc((viewState.lastExport.files || []).join(", "))}</div>`
              : ""
          }
        </div>
      </div>
    `;
  }

  function bindEvents(vaults, snap) {
    container.querySelector("#books-vault-select")?.addEventListener("change", (e) => {
      viewState.vault = e.target.value;
      viewState.lastError = null;
      refresh();
    });
    container.querySelector("#books-toggle-create")?.addEventListener("click", () => {
      viewState.showCreateVault = !viewState.showCreateVault;
      renderShell(vaults, snap);
      bindEvents(vaults, snap);
    });
    container.querySelector("#books-owner-confirm")?.addEventListener("change", (e) => {
      viewState.confirmed = Boolean(e.target.checked);
    });
    container.querySelector("#books-run-sample")?.addEventListener("click", () => {
      runGuidedPumpShopMonth();
    });
    container.querySelectorAll("[data-books-tab]").forEach((btn) => {
      btn.addEventListener("click", () => {
        viewState.tab = btn.dataset.booksTab;
        refresh();
      });
    });
    container.querySelector("#books-from")?.addEventListener("change", (e) => {
      viewState.from = e.target.value;
      refresh();
    });
    container.querySelector("#books-to")?.addEventListener("change", (e) => {
      viewState.to = e.target.value;
      refresh();
    });
    container.querySelector("#books-basis")?.addEventListener("change", (e) => {
      viewState.basis = e.target.value;
      refresh();
    });
    container.querySelector("#books-bank-account")?.addEventListener("change", (e) => {
      viewState.bankAccount = e.target.value;
      refresh();
    });

    // Create Blank Vault
    container.querySelector("#books-create-vault-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const slug = String(fd.get("vault") || "").trim();
      const res = await runMutation(
        "books.vault.create",
        {
          vault: slug,
          company_code: String(fd.get("company_code") || "").trim(),
          legal_name: String(fd.get("legal_name") || "").trim(),
          currency: String(fd.get("currency") || "USD"),
          fiscal_year_start_month: 1,
          linked_cad_project: String(fd.get("linked_cad_project") || "").trim() || null,
          country_iso2: "US",
        },
        `Created private vault '${slug}'`,
      );
      if (res) {
        viewState.vault = slug;
        viewState.showCreateVault = false;
        await refresh();
      }
    });

    // Opening Balance
    container.querySelector("#books-opening-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const amt = String(fd.get("amount") || "0").trim();
      await runMutation(
        "books.opening.record",
        {
          vault: viewState.vault,
          entry_id: String(fd.get("entry_id") || "OPEN-1").trim(),
          date: String(fd.get("date") || viewState.from),
          memo: "Opening checking cash",
          lines: [
            { account: "1100", amount: amt },
            { account: "3000", amount: amt },
          ],
        },
        "Recorded opening balance",
      );
    });

    // Transfer
    container.querySelector("#books-transfer-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      await runMutation(
        "books.transfer.record",
        {
          vault: viewState.vault,
          transfer_id: String(fd.get("transfer_id") || "").trim(),
          date: String(fd.get("date") || viewState.to),
          from_account: String(fd.get("from_account") || "1100").trim(),
          to_account: String(fd.get("to_account") || "2050").trim(),
          amount: String(fd.get("amount") || "0").trim(),
          memo: "Owner account transfer",
        },
        "Recorded transfer",
      );
    });

    // Custom Accounts CRUD
    container.querySelector("#books-create-account-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      await runMutation(
        "books.accounts.create",
        {
          vault: viewState.vault,
          code: String(fd.get("code") || "").trim(),
          name: String(fd.get("name") || "").trim(),
          account_type: String(fd.get("account_type") || "Expense"),
          role: String(fd.get("role") || "Expense"),
        },
        "Added custom account",
      );
    });
    container.querySelectorAll("[data-toggle-acct]").forEach((btn) => {
      btn.addEventListener("click", () => {
        runMutation(
          "books.accounts.deactivate",
          {
            vault: viewState.vault,
            code: btn.dataset.toggleAcct,
            active: btn.dataset.active === "true",
          },
          `Updated account ${btn.dataset.toggleAcct}`,
        );
      });
    });

    // PO, Receiving, Bills
    container.querySelector("#books-po-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      await runMutation(
        "books.po.create",
        {
          vault: viewState.vault,
          po_id: String(fd.get("po_id") || "").trim(),
          date: String(fd.get("date") || viewState.from),
          vendor_id: String(fd.get("vendor_id") || "").trim(),
          vendor_name: String(fd.get("vendor_name") || "").trim(),
          part_id: String(fd.get("part_id") || "").trim(),
          description: `Purchase ${fd.get("part_id")}`,
          quantity: String(fd.get("quantity") || "1"),
          unit_price: String(fd.get("unit_price") || "0"),
        },
        "Created purchase order",
      );
    });
    container.querySelector("#books-receive-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      await runMutation(
        "books.po.receive",
        {
          vault: viewState.vault,
          receipt_id: String(fd.get("receipt_id") || "").trim(),
          po_id: String(fd.get("po_id") || "").trim(),
          date: String(fd.get("date") || viewState.from),
          lot_id: String(fd.get("lot_id") || "LOT1").trim(),
          quantity: String(fd.get("quantity") || "1"),
        },
        "Received inventory lot",
      );
    });
    container.querySelector("#books-bill-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const recId = String(fd.get("receipt_id") || "").trim();
      const offAcct = String(fd.get("offset_account") || "").trim();
      await runMutation(
        "books.bills.record",
        {
          vault: viewState.vault,
          bill_id: String(fd.get("bill_id") || "").trim(),
          date: String(fd.get("date") || viewState.from),
          vendor_id: String(fd.get("vendor_id") || "").trim(),
          vendor_name: String(fd.get("vendor_name") || "").trim(),
          printed_reference: String(fd.get("printed_reference") || "").trim(),
          receipt_id: recId || null,
          offset_account: recId ? null : offAcct || "6320",
          description: "Vendor bill",
          amount: String(fd.get("amount") || "0"),
        },
        "Recorded vendor bill",
      );
    });
    container.querySelectorAll("[data-pay-bill]").forEach((btn) => {
      btn.addEventListener("click", () => {
        runMutation(
          "books.bills.pay",
          {
            vault: viewState.vault,
            payment_id: `PAY-${btn.dataset.payBill.replace(/[^A-Za-z0-9_-]/g, "").slice(0, 12)}-${Date.now().toString(36).slice(-4)}`,
            bill_id: btn.dataset.payBill,
            vendor_id: btn.dataset.vendor,
            date: viewState.to,
            amount: btn.dataset.amount,
            pay_from_account: btn.dataset.acct,
            reference: `Bill payment ${btn.dataset.payBill}`,
          },
          `Paid bill ${btn.dataset.payBill}`,
        );
      });
    });

    // Receipt Capture & Approval
    container.querySelector("#books-receipt-file")?.addEventListener("change", async (e) => {
      const file = e.target.files?.[0];
      if (!file) return;
      const form = container.querySelector("#books-receipt-form");
      if (form) {
        form.querySelector('input[name="filename"]').value = file.name;
        form.querySelector('textarea[name="raw_text"]').value = await file.text();
      }
    });
    container.querySelector("#books-receipt-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const rawText = String(fd.get("raw_text") || "");
      await runMutation(
        "books.receipts.ingest",
        {
          vault: viewState.vault,
          filename: String(fd.get("filename") || "receipt.txt").trim(),
          mime_type: "text/plain",
          raw_text: rawText,
          search_statement_account: viewState.bankAccount,
        },
        "Captured receipt & ran local OCR",
      );
    });
    container.querySelectorAll("[data-approve-receipt]").forEach((btn) => {
      btn.addEventListener("click", () => {
        runMutation(
          "books.receipts.approve",
          {
            vault: viewState.vault,
            receipt_id: btn.dataset.approveReceipt,
            date: viewState.to,
            paid_from_account: "2050",
            splits: [{ category_account: btn.dataset.cat, amount: btn.dataset.amt, memo: "Approved receipt" }],
          },
          `Approved receipt ${btn.dataset.approveReceipt}`,
        );
      });
    });

    // Payroll Import & Reversal
    container.querySelector("#books-payroll-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const gross = toNum(fd.get("gross_wages"), 0);
      const wht = toNum(fd.get("employee_withholdings"), 0);
      const net = Math.max(0, gross - wht).toFixed(2);
      const payDate = String(fd.get("posting_date") || viewState.to);
      const res = await runMutation(
        "books.payroll.import",
        {
          vault: viewState.vault,
          batch_id: String(fd.get("batch_id") || "").trim(),
          provider_name: "External Payroll CSV Import",
          pay_period_start: viewState.from,
          pay_period_end: payDate,
          posting_date: payDate,
          bank_account: "1100",
          lines: [
            {
              cost_center: "OPS",
              gross_wages: String(fd.get("gross_wages") || "0"),
              employer_taxes: String(fd.get("employer_taxes") || "0"),
              employee_withholdings: String(fd.get("employee_withholdings") || "0"),
              net_pay: net,
            },
          ],
          tax_remittance_date: payDate,
        },
        "Imported external payroll register",
      );
      if (res) {
        viewState.lastPayroll = res;
        await refresh();
      }
    });
    container.querySelectorAll("[data-reverse-payroll]").forEach((btn) => {
      btn.addEventListener("click", () => {
        runMutation(
          "books.payroll.reverse",
          {
            vault: viewState.vault,
            batch_id: btn.dataset.reversePayroll,
            reversal_date: viewState.to,
          },
          `Reversed payroll ${btn.dataset.reversePayroll}`,
        );
      });
    });

    // Invoices, Estimates, Collection, Payout, Tax Quote
    container.querySelector("#books-invoice-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      await runMutation(
        "books.invoices.create",
        {
          vault: viewState.vault,
          invoice_id: String(fd.get("invoice_id") || "").trim(),
          date: String(fd.get("date") || viewState.to),
          customer_id: "C-OWNER",
          customer_name: String(fd.get("customer_name") || "").trim(),
          lines: [
            {
              part_id: fd.get("is_service") ? "" : "MOUNT-ASSY",
              description: String(fd.get("description") || "Item").trim(),
              quantity: String(fd.get("quantity") || "1"),
              unit_price: String(fd.get("unit_price") || "0"),
              is_service: Boolean(fd.get("is_service")),
            },
          ],
          tax_amount: String(fd.get("tax_amount") || "0"),
          tax_note: "Illustrative tax (verify jurisdiction filing separately)",
        },
        "Created customer invoice",
      );
    });
    container.querySelectorAll("[data-pay-link]").forEach((btn) => {
      btn.addEventListener("click", () => {
        runMutation(
          "books.payments.link",
          { vault: viewState.vault, invoice_id: btn.dataset.payLink },
          `Generated test payment link for ${btn.dataset.payLink}`,
        );
      });
    });
    container.querySelectorAll("[data-collect-inv]").forEach((btn) => {
      btn.addEventListener("click", () => {
        runMutation(
          "books.payments.collect",
          {
            vault: viewState.vault,
            payment_id: `PAY-${btn.dataset.collectInv}`,
            invoice_id: btn.dataset.collectInv,
            date: viewState.to,
            amount: btn.dataset.amount,
            deposit_account: "1150",
            reference: `Payment ${btn.dataset.collectInv}`,
          },
          `Collected ${btn.dataset.collectInv} into processor clearing`,
        );
      });
    });
    container.querySelector("#books-payout-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      await runMutation(
        "books.payments.payout",
        {
          vault: viewState.vault,
          payout_id: String(fd.get("payout_id") || "").trim(),
          date: String(fd.get("date") || viewState.to),
          bank_account: "1100",
          processor_account: "1150",
          fee_account: "6200",
          gross_collected: String(fd.get("gross_collected") || "0"),
          fee_amount: String(fd.get("fee_amount") || "0"),
          net_deposit: String(fd.get("net_deposit") || "0"),
          reference: "Processor payout",
        },
        "Recorded processor payout",
      );
    });
    container.querySelector("#books-grouped-payout-btn")?.addEventListener("click", () => {
      runMutation(
        "books.payments.payout",
        {
          vault: viewState.vault,
          payout_id: "STR-POUT-GROUPED",
          date: viewState.to,
          bank_account: "1100",
          processor_account: "1150",
          fee_account: "6200",
          items: [
            { item_id: "ch_1", kind: "charge", amount: "24.00", description: "Book A" },
            { item_id: "ch_2", kind: "charge", amount: "36.00", description: "Paired Offer" },
            { item_id: "ch_3", kind: "charge", amount: "24.00", description: "Book B" },
            { item_id: "re_1", kind: "refund", amount: "24.00", description: "Refund Book B" },
          ],
          direct_revenue_account: "4000",
          fee_amount: "3.00",
          net_deposit: "57.00",
          reference: "Synthetic grouped payout",
        },
        "Recorded grouped storefront payout ($57 net)",
      );
    });
    container.querySelector("#books-tax-quote-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const stCode = String(fd.get("ship_to_state") || "NE").trim().toUpperCase();
      try {
        viewState.taxQuote = await api.booksOp("books.tax.quote", {
          vault: viewState.vault,
          date: viewState.to,
          ship_to_state: stCode,
          ship_to_city: String(fd.get("ship_to_city") || "Omaha").trim(),
          ship_to_postal_code: String(fd.get("ship_to_postal_code") || "68102").trim(),
          ship_to_country: "US",
          subtotal: String(fd.get("subtotal") || "0").trim(),
          nexus_states: [stCode],
        });
        await refresh();
      } catch (err) {
        viewState.lastError = err;
        await refresh();
      }
    });
    container.querySelector("#books-estimate-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      await runMutation(
        "books.estimates.create",
        {
          vault: viewState.vault,
          estimate_id: String(fd.get("estimate_id") || "").trim(),
          date: String(fd.get("date") || viewState.from),
          customer_id: "C-EST",
          customer_name: String(fd.get("customer_name") || "").trim(),
          lines: [
            {
              part_id: "",
              description: String(fd.get("description") || "Service").trim(),
              quantity: "1",
              unit_price: String(fd.get("unit_price") || "0"),
              is_service: true,
            },
          ],
        },
        "Created customer estimate",
      );
    });

    // Banking & Reconciliation
    container.querySelector("#books-import-stmt-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const pEnd = String(fd.get("period_end") || viewState.to);
      const fmt = String(fd.get("format") || "csv");
      const res = await runMutation(
        "books.statements.import",
        {
          vault: viewState.vault,
          account_code: viewState.bankAccount,
          format: fmt,
          source_label: `statement-${viewState.bankAccount}-${pEnd}.${fmt === "ofx" ? "ofx" : "csv"}`,
          statement_id: `STMT-${viewState.bankAccount}-${pEnd.slice(0, 7)}`,
          period_start: viewState.from,
          period_end: pEnd,
          raw_content: String(fd.get("raw_content") || ""),
          opening_balance: String(fd.get("opening_balance") || "0"),
          closing_balance: String(fd.get("closing_balance") || "0"),
        },
        "Imported bank statement",
      );
      if (res) {
        viewState.lastNotice = {
          tone: "pass",
          title: `Statement Import (${viewState.bankAccount})`,
          message: `Imported ${res.imported_count}, skipped ${res.duplicate_skipped_count} duplicates, updated ${res.updated_pending_count} pending, removed ${res.removed_pending_count} pending.`,
        };
        await refresh();
      }
    });
    container.querySelectorAll("[data-match-line]").forEach((btn) => {
      btn.addEventListener("click", () => {
        runMutation(
          "books.statements.match",
          {
            vault: viewState.vault,
            line_id: btn.dataset.matchLine,
            journal_entry_id: btn.dataset.je,
          },
          "Matched statement line without duplicating",
        );
      });
    });
    container.querySelectorAll("[data-post-line]").forEach((btn) => {
      btn.addEventListener("click", () => {
        runMutation(
          "books.statements.create_and_match",
          {
            vault: viewState.vault,
            line_id: btn.dataset.postLine,
            category_account: btn.dataset.cat,
            memo: "Bank fee from statement",
          },
          "Recorded missing statement fee & matched",
        );
      });
    });
    container.querySelector("#books-lock-reconcile")?.addEventListener("click", () => {
      const rec = snap?.reconcile || {};
      runMutation(
        "books.reconcile.complete",
        {
          vault: viewState.vault,
          reconciliation_id: `REC-${viewState.bankAccount}-${viewState.to.slice(0, 7)}`,
          account_code: viewState.bankAccount,
          cutoff_date: viewState.to,
          statement_opening: String(rec.statement_opening ?? "0.00"),
          statement_closing: String(rec.statement_closing ?? "0.00"),
        },
        `Locked reconciliation for ${viewState.bankAccount}`,
      );
    });
    container.querySelector("#books-reopen-reconcile")?.addEventListener("click", (e) => {
      runMutation(
        "books.reconcile.reopen",
        {
          vault: viewState.vault,
          reconciliation_id: e.target.dataset.recId,
          reason: "Owner review adjustment",
        },
        "Reopened reconciliation with audit trail",
      );
    });

    // Future Quote, Month Close, Export & Restore
    container.querySelector("#books-quote-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      await runMutation(
        "books.quote.compare",
        {
          vault: viewState.vault,
          proposal_id: `Q-${Date.now().toString(36).slice(-5)}`,
          date: String(fd.get("date") || "2026-07-01"),
          baseline_work_order_id: String(fd.get("baseline_work_order_id") || "WO1").trim(),
          proposed_revision: String(fd.get("proposed_revision") || "R2").trim(),
          proposed_part_id: String(fd.get("proposed_part_id") || "PUMP-B").trim(),
          planned_units: String(fd.get("planned_units") || "8").trim(),
          proposed_unit_price: String(fd.get("proposed_unit_price") || "22.00").trim(),
          physical_fit_status: "unverified",
          notes: "Owner candidate supplier quote comparison",
        },
        "Evaluated isolated future quote (zero prior-month change)",
      );
    });
    container.querySelector("#books-close-month-btn")?.addEventListener("click", () => {
      const [y, m] = viewState.to.split("-").map((n) => Number(n));
      runMutation(
        "books.period.close",
        { vault: viewState.vault, year: y, month: m },
        `Closed ${viewState.to.slice(0, 7)} books`,
      );
    });
    container.querySelector("#books-export-acct-btn")?.addEventListener("click", async () => {
      const res = await runMutation(
        "books.export.accountant",
        {
          vault: viewState.vault,
          from: viewState.from,
          to: viewState.to,
          export_name: `${viewState.vault}-accountant-${viewState.to.slice(0, 7)}`,
        },
        "Exported accountant package + portable vault backup",
      );
      if (res) {
        viewState.lastExport = res;
        await refresh();
      }
    });
    container.querySelector("#books-export-restore-btn")?.addEventListener("click", async () => {
      const archiveName = `${viewState.vault}-verify.tar.gz`;
      const destVault = `${viewState.vault}-restored-${Date.now().toString(36).slice(-4)}`;
      const exp = await runMutation(
        "books.vault.export",
        { vault: viewState.vault, archive_name: archiveName },
        `Exported ${archiveName}`,
      );
      if (!exp) return;
      const rest = await runMutation(
        "books.vault.restore",
        { archive_name: archiveName, dest_vault: destVault },
        `Restored and verified in fresh vault '${destVault}'`,
      );
      if (rest) {
        viewState.vault = destVault;
        await refresh();
      }
    });
  }

  await refresh();
  return () => {};
}
