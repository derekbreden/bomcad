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

// Isolated fictional sample CSVs used ONLY when creating a separate fictional sample company.
const SAMPLE_CHECKING_CSV = [
  "date,id,description,amount",
  "2026-06-08,B1,Credit card payment,-300.00",
  "2026-06-18,B2,Card processor deposit,630.00",
  "2026-06-30,B3,Monthly bank service fee,-5.00",
].join("\n");

const SAMPLE_CARD_CSV = [
  "date,id,description,amount",
  "2026-06-05,C1,Pump Parts Co.,300.00",
  "2026-06-08,C2,Card payment - thank you,-300.00",
].join("\n");

function pad2(n) {
  return String(n).padStart(2, "0");
}

function monthRange(year, month) {
  const lastDay = new Date(year, month, 0).getDate();
  const mm = pad2(month);
  return {
    ym: `${year}-${mm}`,
    from: `${year}-${mm}-01`,
    to: `${year}-${mm}-${pad2(lastDay)}`,
  };
}

function currentMonthRange(now = new Date()) {
  return monthRange(now.getFullYear(), now.getMonth() + 1);
}

function nextMonthFirstDay(isoDate) {
  const m = /^(\d{4})-(\d{2})/.exec(String(isoDate || ""));
  if (!m) {
    const now = new Date();
    const ny = now.getMonth() === 11 ? now.getFullYear() + 1 : now.getFullYear();
    const nm = now.getMonth() === 11 ? 1 : now.getMonth() + 2;
    return `${ny}-${pad2(nm)}-01`;
  }
  const y = Number(m[1]);
  const mo = Number(m[2]);
  const ny = mo === 12 ? y + 1 : y;
  const nm = mo === 12 ? 1 : mo + 1;
  return `${ny}-${pad2(nm)}-01`;
}

function extractActivityMonths(records) {
  const months = new Set();
  const addDate = (d) => {
    const m = /^(\d{4})-(\d{2})-\d{2}/.exec(String(d || ""));
    if (m) months.add(`${m[1]}-${m[2]}`);
  };
  for (const b of records.builds || []) addDate(b.date);
  for (const s of records.shipments || []) addDate(s.date);
  for (const p of records.pos || []) addDate(p.date);
  for (const b of records.bills?.bills || []) addDate(b.date);
  for (const inv of records.invoices?.invoices || []) addDate(inv.date);
  for (const est of records.estimates || []) addDate(est.date);
  for (const l of records.stmtLines || []) addDate(l.date);
  for (const r of records.receipts || []) addDate(r.extracted?.date);
  return [...months].sort();
}

function createInitialState() {
  const cur = currentMonthRange();
  return {
    vault: "",
    tab: "review",
    basis: "accrual",
    from: cur.from,
    to: cur.to,
    bankAccount: "1100",
    // Always false by default; must be explicitly checked per posting and resets on every post or vault switch.
    confirmed: false,
    manualDateVaults: new Set(),
    availableMonths: [],
    autoPeriodNote: "",
    lastNotice: null,
    lastError: null,
    taxQuote: null,
    lastExport: null,
    lastPayroll: null,
    showCreateVault: false,
    walkthroughRunning: false,
    walkthroughLog: [],
  };
}

const viewState = createInitialState();

function isZeroDec(val) {
  const n = toNum(val, NaN);
  return Number.isFinite(n) && Math.abs(n) < 1e-6;
}

function fmtMarginPct(raw) {
  const s = String(raw || "").trim();
  if (!s) return "";
  return s.endsWith("%") ? s : `${s}%`;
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
    s === "soft_closed" ||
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
  if (s === "soft_closed") return "soft closed";
  return String(status || "—").replaceAll("_", " ");
}

function resetSignOff(container) {
  viewState.confirmed = false;
  const cb = container?.querySelector?.("#books-owner-confirm");
  if (cb) cb.checked = false;
}

function setInlineFeedback(container, html, { highlightSignOff = false } = {}) {
  const slot = container?.querySelector?.("#books-inline-feedback");
  if (slot) {
    slot.innerHTML = html || "";
  }
  const bar = container?.querySelector?.("#books-signoff-bar");
  if (bar && bar.classList) {
    bar.classList.toggle("books-signoff-highlight", Boolean(highlightSignOff));
  }
  if (highlightSignOff) {
    const cb = container?.querySelector?.("#books-owner-confirm");
    cb?.focus?.();
  }
}

export async function renderBooks(container, ctx, isStale = () => false) {
  const { api, toast } = ctx;
  const getRole = () => ctx.role || "admin";
  // Always require a fresh owner decision whenever Books is opened/mounted.
  viewState.confirmed = false;
  container.innerHTML = loadingState("Loading private SQLite Books workspace…");

  async function detectVaultActivePeriod(vaultSlug) {
    const [pos, builds, shipments, billsAll, invoicesAll, estimates, receipts, chkLines, cardLines] = await Promise.all([
      api.booksOp("books.po.list", { vault: vaultSlug }).catch(() => []),
      api.booksOp("books.builds.list", { vault: vaultSlug }).catch(() => []),
      api.booksOp("books.shipments.list", { vault: vaultSlug }).catch(() => []),
      api.booksOp("books.bills.list", { vault: vaultSlug, as_of: "9999-12-31" }).catch(() => ({ bills: [] })),
      api.booksOp("books.invoices.list", { vault: vaultSlug, as_of: "9999-12-31" }).catch(() => ({ invoices: [] })),
      api.booksOp("books.estimates.list", { vault: vaultSlug }).catch(() => []),
      api.booksOp("books.receipts.list", { vault: vaultSlug }).catch(() => []),
      api.booksOp("books.statements.list", { vault: vaultSlug, account_code: "1100" }).catch(() => []),
      api.booksOp("books.statements.list", { vault: vaultSlug, account_code: "2050" }).catch(() => []),
    ]);
    const months = extractActivityMonths({
      pos: Array.isArray(pos) ? pos : [],
      builds: Array.isArray(builds) ? builds : [],
      shipments: Array.isArray(shipments) ? shipments : [],
      bills: billsAll,
      invoices: invoicesAll,
      estimates: Array.isArray(estimates) ? estimates : [],
      receipts: Array.isArray(receipts) ? receipts : [],
      stmtLines: [
        ...(Array.isArray(chkLines) ? chkLines : []),
        ...(Array.isArray(cardLines) ? cardLines : []),
      ],
    });
    viewState.availableMonths = months;

    if (!viewState.manualDateVaults.has(vaultSlug)) {
      if (months.length > 0) {
        const latestYm = months[months.length - 1];
        const [y, m] = latestYm.split("-").map(Number);
        const range = monthRange(y, m);
        viewState.from = range.from;
        viewState.to = range.to;
        const cur = currentMonthRange();
        viewState.autoPeriodNote =
          latestYm !== cur.ym
            ? `Showing latest recorded month (${latestYm}) automatically.`
            : "";
      } else {
        const cur = currentMonthRange();
        viewState.from = cur.from;
        viewState.to = cur.to;
        viewState.autoPeriodNote = "";
      }
    }
  }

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
    const prevVault = viewState.vault;
    if (!viewState.vault || !vaults.some((v) => v.slug === viewState.vault)) {
      viewState.vault = vaults[0]?.slug || "";
      if (viewState.vault !== prevVault) {
        viewState.confirmed = false;
        viewState.taxQuote = null;
        viewState.lastExport = null;
        viewState.lastPayroll = null;
      }
    }

    let snapshot = null;
    if (viewState.vault) {
      try {
        await detectVaultActivePeriod(viewState.vault);
        if (isStale()) return;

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

  async function runMutation(op, payload, successMsg, { resetVaultAfter = false, onSuccess = null } = {}) {
    viewState.lastError = null;
    if (!viewState.confirmed) {
      // Preserve every typed form value in the DOM — update inline feedback in place without re-rendering!
      const msg =
        "Review your entries below, check Owner Sign-Off to confirm this single posting, and submit again. Your typed inputs have been preserved.";
      viewState.lastNotice = {
        tone: "warn",
        title: "Fresh Owner Sign-Off Required",
        message: msg,
      };
      setInlineFeedback(container, banner(viewState.lastNotice), { highlightSignOff: true });
      toast?.("Check Owner Sign-Off to confirm this posting", "warn");
      return null;
    }
    try {
      const data = await api.booksOp(op, {
        ...payload,
        confirmed: true,
      });
      // Immediately reset sign-off after every completed posting so the next action requires a fresh owner decision!
      resetSignOff(container);
      viewState.lastNotice = {
        tone: "pass",
        title: successMsg || `${op} completed`,
        message: "Committed to private SQLite company vault. Owner Sign-Off has been reset for the next action.",
      };
      if (resetVaultAfter && payload.vault) {
        viewState.vault = payload.vault;
      }
      if (typeof onSuccess === "function") {
        onSuccess(data);
      }
      toast?.(successMsg || `${op} saved`, "pass");
      await refresh();
      return data;
    } catch (err) {
      // Preserve typed form inputs on rejection so the owner can correct the value and retry cleanly!
      viewState.lastError = err;
      resetSignOff(container);
      setInlineFeedback(container, errorBanner(err, { context: "Books Operation Rejected" }), {
        highlightSignOff: false,
      });
      toast?.(err?.message || `Failed: ${op}`, "danger");
      return null;
    }
  }

  async function runSeparateFictionalSampleCompany() {
    if (!viewState.confirmed) {
      viewState.lastNotice = {
        tone: "warn",
        title: "Fresh Owner Sign-Off Required",
        message:
          "Check Owner Sign-Off to create a separate fictional sample company vault (your existing real vaults are never modified).",
      };
      setInlineFeedback(container, banner(viewState.lastNotice), { highlightSignOff: true });
      toast?.("Check Owner Sign-Off first", "warn");
      return;
    }
    viewState.walkthroughRunning = true;
    viewState.walkthroughLog = [];
    viewState.lastError = null;
    const slug = `sample-workshop-${Date.now().toString(36).slice(-5)}`;
    const step = async (label, op, payload) => {
      const res = await api.booksOp(op, { ...payload, confirmed: true });
      viewState.walkthroughLog.push(`${label} ✓`);
      return res;
    };

    try {
      await step("1. Separate blank sample SQLite vault created", "books.vault.create", {
        vault: slug,
        company_code: "PUMP01",
        legal_name: "Fictional Pump Shop LLC (Sample)",
        currency: "USD",
        fiscal_year_start_month: 1,
        linked_cad_project: "examples/pump-mount",
        country_iso2: "US",
      });
      viewState.vault = slug;
      viewState.manualDateVaults.delete(slug);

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

      const checkingPayload = {
        vault: slug,
        account_code: "1100",
        format: "csv",
        source_label: "checking-june-2026.csv",
        statement_id: "STMT-CHK-2026-06",
        period_start: "2026-06-01",
        period_end: "2026-06-30",
        raw_content: SAMPLE_CHECKING_CSV,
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
        raw_content: SAMPLE_CARD_CSV,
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

      viewState.confirmed = false;
      viewState.lastNotice = {
        tone: "pass",
        title: `Created separate fictional sample company '${slug}'`,
        message: "Every number below is computed live from its isolated SQLite vault. Owner Sign-Off has been reset.",
      };
      toast?.(`Fictional sample company '${slug}' ready`, "pass");
    } catch (err) {
      viewState.confirmed = false;
      viewState.lastError = err;
      toast?.(err?.message || "Sample company run failed", "danger");
    } finally {
      viewState.walkthroughRunning = false;
      await refresh();
    }
  }

  function renderShell(vaults, snap) {
    const role = (getRole?.() || "admin").toLowerCase();
    const isAgent = role === "agent" || role === "auditor";
    const ccy = snap?.summary?.meta?.currency || snap?.summary?.currency || "USD";
    const periodStatus = String(snap?.dashboard?.period_status || "open").toLowerCase();
    const isPeriodClosed = periodStatus === "closed" || periodStatus === "soft_closed";
    const activeYm = String(viewState.to || "").slice(0, 7);

    const vaultOptions = vaults
      .map((v) => {
        const m = v.summary?.meta || v.summary || {};
        return `<option value="${esc(v.slug)}" ${v.slug === viewState.vault ? "selected" : ""}>${esc(m.legal_name || v.slug)} (${esc(m.company_code || v.slug)} · ${esc(m.currency || "USD")})</option>`;
      })
      .join("");

    const tabsHtml = TABS.map(
      (t) =>
        `<button type="button" class="btn btn-sm ${viewState.tab === t.id ? "btn-primary" : "btn-subtle"}" data-books-tab="${esc(t.id)}">${esc(t.label)}</button>`,
    ).join("");

    const curRange = currentMonthRange();
    const periodJumpOptions = [
      ...viewState.availableMonths.map(
        (ym) => `<option value="${esc(ym)}" ${ym === activeYm ? "selected" : ""}>Recorded: ${esc(ym)}</option>`,
      ),
      ...(viewState.availableMonths.includes(curRange.ym)
        ? []
        : [`<option value="${esc(curRange.ym)}" ${curRange.ym === activeYm ? "selected" : ""}>Current: ${esc(curRange.ym)}</option>`]),
    ].join("");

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
            <button type="button" id="books-toggle-create" class="btn btn-sm btn-primary">+ Blank Company Vault</button>
            ${
              viewState.vault
                ? `<a class="btn btn-sm btn-subtle" href="${esc(api.booksVaultDownloadUrl(viewState.vault))}" download>Download .tar.gz Backup</a>`
                : ""
            }
          </div>
        </div>
        <div id="books-signoff-bar" class="card-body" style="display:flex;flex-wrap:wrap;gap:12px;align-items:center;justify-content:space-between;padding-top:10px;padding-bottom:10px;">
          <div style="display:flex;flex-wrap:wrap;gap:6px;align-items:center;">
            ${badge("SQLite Vault + Attachments: Local", "pass")}
            ${badge("CSV / OFX / OCR / PDF: Local", "pass")}
            ${badge("Bank Feeds / Stripe / Payroll / Tax Filing: Sandbox & Import Boundary", "info")}
            <button type="button" id="books-run-sample" class="btn btn-sm btn-subtle" title="Creates a separate fictional sample company vault without modifying any existing company" ${viewState.walkthroughRunning ? "disabled" : ""}>
              ${viewState.walkthroughRunning ? "Creating Sample Company…" : "Sandbox: Separate Sample Company"}
            </button>
          </div>
          <label style="display:inline-flex;flex-direction:row;align-items:center;gap:6px;font-size:0.85rem;cursor:pointer;color:var(--fg);">
            <input type="checkbox" id="books-owner-confirm" ${viewState.confirmed ? "checked" : ""} ${isAgent ? "disabled" : ""}>
            <span><strong>Owner Sign-Off</strong> (fresh confirmation required per posting)</span>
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
            <label>Vault Slug<input name="vault" type="text" class="input" required placeholder="e.g. workshop-2026" value=""></label>
            <label>Company Code<input name="company_code" type="text" class="input" required placeholder="e.g. SHOP01" value=""></label>
            <label>Legal Name<input name="legal_name" type="text" class="input" required placeholder="Company legal name" value=""></label>
            <label>Currency
              <select name="currency" class="input">
                <option value="USD" selected>USD</option>
                <option value="EUR">EUR</option>
                <option value="GBP">GBP</option>
                <option value="CAD">CAD</option>
                <option value="MXN">MXN</option>
              </select>
            </label>
            <label>Linked CAD Project (optional)<input name="linked_cad_project" type="text" class="input" placeholder="Optional CAD project path" value=""></label>
            <button type="submit" class="btn btn-primary">Create Blank Vault</button>
          </form>
        </div>
      </div>`
        : "";

    const walkthroughHtml = viewState.walkthroughLog.length
      ? `<details class="card" style="margin-bottom: var(--card-gap);">
           <summary class="card-header" style="cursor:pointer;display:flex;align-items:center;justify-content:space-between;list-style:none;">
             <strong>Isolated Fictional Sample Company Log</strong>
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
        "Create a blank SQLite company above (requiring Owner Sign-Off) or spin up a separate fictional sample company from the Sandbox button.",
      );
    } else {
      const closedBanner = isPeriodClosed
        ? banner({
            tone: "info",
            title: `Period ${activeYm} is ${humanStatusLabel(periodStatus)}`,
            message:
              "Historical postings into a closed month are blocked. You can inspect statements, PDFs, margin traces, backups, or compare non-GL future quotes — or switch the period above to an open month for new transactions.",
          })
        : "";

      bodyHtml = `
        <div style="display:flex;flex-wrap:wrap;gap:8px;align-items:center;justify-content:space-between;margin-bottom:var(--card-gap);">
          <div style="display:flex;flex-wrap:wrap;gap:6px;align-items:center;">
            ${tabsHtml}
            ${badge(`Period ${activeYm}: ${humanStatusLabel(periodStatus)}`, booksTone(periodStatus))}
          </div>
          <div style="display:flex;flex-wrap:wrap;gap:8px;align-items:center;font-size:0.85rem;">
            ${
              periodJumpOptions
                ? `<select id="books-period-jump" class="input" style="width:auto;" aria-label="Jump to recorded month">${periodJumpOptions}</select>`
                : ""
            }
            <label style="display:inline-flex;flex-direction:row;align-items:center;gap:4px;">From <input id="books-from" type="date" class="input" style="width:auto;" value="${esc(viewState.from)}"></label>
            <label style="display:inline-flex;flex-direction:row;align-items:center;gap:4px;">To <input id="books-to" type="date" class="input" style="width:auto;" value="${esc(viewState.to)}"></label>
            <select id="books-basis" class="input" style="width:auto;" aria-label="Statement focus">
              <option value="accrual" ${viewState.basis === "accrual" ? "selected" : ""}>Accrual Profit &amp; Loss</option>
              <option value="cash" ${viewState.basis === "cash" ? "selected" : ""}>Bank Activity Focus</option>
            </select>
          </div>
        </div>
        ${
          viewState.autoPeriodNote
            ? `<div class="muted" style="font-size:0.8rem;margin-top:-10px;margin-bottom:10px;">${esc(viewState.autoPeriodNote)}</div>`
            : ""
        }
        ${closedBanner}
        ${renderTabBody(snap, ccy, { isPeriodClosed, periodStatus, activeYm })}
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
        .books-signoff-highlight {
          outline: 2px solid var(--warn);
          background: var(--warn-bg);
          border-radius: var(--radius-sm);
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
        <div id="books-inline-feedback">${noticeHtml}${errHtml}</div>
        ${createVaultHtml}
        ${walkthroughHtml}
        ${bodyHtml}
      </div>
    `;
  }

  function renderTabBody(snap, ccy, periodCtx) {
    switch (viewState.tab) {
      case "money_out":
        return renderMoneyOut(snap, ccy, periodCtx);
      case "money_in":
        return renderMoneyIn(snap, ccy, periodCtx);
      case "banking":
        return renderBanking(snap, ccy, periodCtx);
      case "builds_close":
        return renderBuildsAndClose(snap, ccy, periodCtx);
      case "review":
      default:
        return renderReview(snap, ccy, periodCtx);
    }
  }

  function normEnum(val) {
    return String(val || "")
      .replace(/([a-z0-9])([A-Z])/g, "$1_$2")
      .toLowerCase();
  }

  function activeAccountOptions(accounts, roles = null, emptyLabel = "Select account…") {
    const allowed = roles ? new Set(roles.map(normEnum)) : null;
    const filtered = (accounts || []).filter(
      (a) => a.active && (!allowed || allowed.has(normEnum(a.role)) || allowed.has(normEnum(a.account_type))),
    );
    return [
      `<option value="">${esc(emptyLabel)}</option>`,
      ...filtered.map(
        (a) => `<option value="${esc(a.code)}">${esc(a.code)} · ${esc(a.name)}</option>`,
      ),
    ].join("");
  }

  function renderReview(snap, ccy, { isPeriodClosed }) {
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
    const bankCardOpts = activeAccountOptions(accounts, ["Bank", "CreditCard"], "Select bank/card…");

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
              <label>Entry ID<input name="entry_id" type="text" class="input mono" placeholder="e.g. OPEN-1" value="" required></label>
              <label>Date<input name="date" type="date" class="input" value="${esc(viewState.from)}" required></label>
              <label>Checking Cash (1100)<input name="amount" type="text" class="input mono" placeholder="0.00" value="" required></label>
              <button type="submit" class="btn btn-primary btn-sm" ${isPeriodClosed ? "disabled title=\"Period is closed\"" : ""}>Record Opening Cash</button>
            </form>
            <form id="books-transfer-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(115px,1fr));gap:8px;align-items:end;">
              <label>Transfer ID<input name="transfer_id" type="text" class="input mono" placeholder="e.g. XFER-1" value="" required></label>
              <label>Date<input name="date" type="date" class="input" value="${esc(viewState.to)}" required></label>
              <label>From Account<select name="from_account" class="input" required>${bankCardOpts}</select></label>
              <label>To Account<select name="to_account" class="input" required>${bankCardOpts}</select></label>
              <label>Amount<input name="amount" type="text" class="input mono" placeholder="0.00" value="" required></label>
              <button type="submit" class="btn btn-subtle btn-sm" ${isPeriodClosed ? "disabled title=\"Period is closed\"" : ""}>Post Transfer</button>
            </form>
          </div>
        </div>

        <div class="card">
          <div class="card-header"><strong>Custom Chart of Accounts</strong> ${badge(`${accounts.length} accounts`, "neutral")}</div>
          <div class="card-body">
            <form id="books-create-account-form" style="display:grid;grid-template-columns:90px 1fr 110px 110px auto;gap:8px;align-items:end;margin-bottom:10px;">
              <label>Code<input name="code" type="text" class="input mono" placeholder="e.g. 6450" value="" required></label>
              <label>Name<input name="name" type="text" class="input" placeholder="Account name" value="" required></label>
              <label>Type
                <select name="account_type" class="input">
                  <option value="expense">Expense</option>
                  <option value="asset">Asset</option>
                  <option value="liability">Liability</option>
                  <option value="revenue">Revenue</option>
                  <option value="equity">Equity</option>
                </select>
              </label>
              <label>Role
                <select name="role" class="input">
                  <option value="expense">Expense</option>
                  <option value="bank">Bank</option>
                  <option value="credit_card">Credit Card</option>
                  <option value="revenue">Revenue</option>
                  <option value="other">Other</option>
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

  function renderMoneyOut(snap, ccy, { isPeriodClosed }) {
    const pos = snap.pos || [];
    const billsReport = snap.bills || { bills: [] };
    const bills = billsReport.bills || [];
    const receipts = snap.receipts || [];
    const openPos = pos.filter((p) => p.status !== "received");
    const poSelectHtml = openPos.length
      ? `<select name="po_id" class="input" required>
           <option value="">Select open PO…</option>
           ${openPos.map((p) => `<option value="${esc(p.po_id)}">${esc(p.po_id)} · ${esc(p.part_id)} (${esc(p.vendor_name)})</option>`).join("")}
         </select>`
      : `<input name="po_id" type="text" class="input mono" placeholder="PO ID" value="" required>`;

    return `
      <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(340px,1fr));gap:var(--card-gap);margin-bottom:var(--card-gap);">
        <div class="card">
          <div class="card-header"><strong>Purchase Orders &amp; FIFO Receiving</strong></div>
          <div class="card-body" style="display:flex;flex-direction:column;gap:12px;">
            <form id="books-po-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(120px,1fr));gap:8px;align-items:end;">
              <label>PO ID<input name="po_id" type="text" class="input mono" placeholder="e.g. PO-1001" value="" required></label>
              <label>Date<input name="date" type="date" class="input" value="${esc(viewState.to)}" required></label>
              <label>Vendor ID<input name="vendor_id" type="text" class="input" placeholder="e.g. V-100" value="" required></label>
              <label>Vendor Name<input name="vendor_name" type="text" class="input" placeholder="Supplier name" value="" required></label>
              <label>Part ID<input name="part_id" type="text" class="input mono" placeholder="Part number" value="" required></label>
              <label>Qty<input name="quantity" type="text" class="input mono" placeholder="0" value="" required></label>
              <label>Unit Price<input name="unit_price" type="text" class="input mono" placeholder="0.00" value="" required></label>
              <button type="submit" class="btn btn-primary btn-sm" ${isPeriodClosed ? "disabled" : ""}>Create PO</button>
            </form>
            <form id="books-receive-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(115px,1fr));gap:8px;align-items:end;">
              <label>Receipt ID<input name="receipt_id" type="text" class="input mono" placeholder="e.g. REC-1" value="" required></label>
              <label>PO ID${poSelectHtml}</label>
              <label>Date<input name="date" type="date" class="input" value="${esc(viewState.to)}" required></label>
              <label>Lot ID<input name="lot_id" type="text" class="input mono" placeholder="e.g. LOT-01" value="" required></label>
              <label>Qty<input name="quantity" type="text" class="input mono" placeholder="0" value="" required></label>
              <button type="submit" class="btn btn-subtle btn-sm" ${isPeriodClosed ? "disabled" : ""}>Receive Stock</button>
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
              <label>Bill ID<input name="bill_id" type="text" class="input mono" placeholder="e.g. BILL-1" value="" required></label>
              <label>Date<input name="date" type="date" class="input" value="${esc(viewState.to)}" required></label>
              <label>Vendor ID<input name="vendor_id" type="text" class="input" placeholder="e.g. V-100" value="" required></label>
              <label>Vendor Name<input name="vendor_name" type="text" class="input" placeholder="Supplier name" value="" required></label>
              <label>Printed Ref<input name="printed_reference" type="text" class="input mono" placeholder="Vendor invoice #" value="" required></label>
              <label>Receipt ID (optional)
                <input name="receipt_id" type="text" class="input mono" list="books-goods-receipts" placeholder="PO receipt ID" value="">
                <datalist id="books-goods-receipts">${(snap.dashboard?.goods_receipts || []).map((gr) => `<option value="${esc(gr.receipt_id)}"></option>`).join("")}</datalist>
              </label>
              <label>Expense Acct (if no rec)<input name="offset_account" type="text" class="input mono" placeholder="e.g. 6320" value=""></label>
              <label>Amount<input name="amount" type="text" class="input mono" placeholder="0.00" value="" required></label>
              <button type="submit" class="btn btn-primary btn-sm" ${isPeriodClosed ? "disabled" : ""}>Record Bill</button>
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
                                toNum(b.open_amount, 0) > 1e-6 && !isPeriodClosed
                                  ? `<button type="button" class="btn btn-subtle btn-sm" data-pay-bill="${esc(b.internal_bill_id || b.bill_id)}" data-vendor="${esc(b.vendor_id)}" data-amount="${esc(b.open_amount)}" data-acct="1100">Bank</button>
                                     <button type="button" class="btn btn-subtle btn-sm" data-pay-bill="${esc(b.internal_bill_id || b.bill_id)}" data-vendor="${esc(b.vendor_id)}" data-amount="${esc(b.open_amount)}" data-acct="2050">Card</button>`
                                  : `<span class="muted">${toNum(b.open_amount, 0) <= 1e-6 ? "Paid" : "Closed period"}</span>`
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
                <label>Filename<input name="filename" type="text" class="input" placeholder="e.g. receipt.txt" value="" required></label>
                <label>Or Upload File<input id="books-receipt-file" type="file" class="input"></label>
              </div>
              <label>Receipt Text / OCR Extract
                <textarea name="raw_text" class="input mono" rows="3" placeholder="Paste receipt text or upload a file…"></textarea>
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
                                r.status !== "approved" && !isPeriodClosed
                                  ? `<button type="button" class="btn btn-primary btn-sm" data-approve-receipt="${esc(r.receipt_id)}" data-cat="${esc(r.extracted?.suggested_category || "6320")}" data-amt="${esc(r.extracted?.total || "")}">Approve &amp; Post</button>`
                                  : `<span class="mono muted">${esc(r.linked_journal_id || (isPeriodClosed ? "Closed period" : "linked"))}</span>`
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
              <label>Batch ID<input name="batch_id" type="text" class="input mono" placeholder="e.g. PR-001" value="" required></label>
              <label>Pay Date<input name="posting_date" type="date" class="input" value="${esc(viewState.to)}" required></label>
              <label>Gross Wages<input name="gross_wages" type="text" class="input mono" placeholder="0.00" value="" required></label>
              <label>Employer Tax<input name="employer_taxes" type="text" class="input mono" placeholder="0.00" value="" required></label>
              <label>Withholdings<input name="employee_withholdings" type="text" class="input mono" placeholder="0.00" value="" required></label>
              <button type="submit" class="btn btn-primary btn-sm" ${isPeriodClosed ? "disabled" : ""}>Import Payroll</button>
            </form>
            ${
              viewState.lastPayroll
                ? `<div class="banner banner-info" style="margin-top:10px;">
                     <div>Payroll <strong>${esc(viewState.lastPayroll.batch_id)}</strong> (${esc(viewState.lastPayroll.provider_name)}): Net Pay ${moneyCell(viewState.lastPayroll.total_net_pay, ccy)} · Tax Remittance ${moneyCell(viewState.lastPayroll.total_tax_remittance, ccy)}</div>
                     <button type="button" class="btn btn-subtle btn-sm" data-reverse-payroll="${esc(viewState.lastPayroll.batch_id)}" ${isPeriodClosed ? "disabled" : ""}>Reverse Batch</button>
                   </div>`
                : ""
            }
          </div>
        </div>
      </div>
    `;
  }

  function renderMoneyIn(snap, ccy, { isPeriodClosed }) {
    const invReport = snap.invoices || { invoices: [] };
    const invoices = invReport.invoices || [];
    const estimates = snap.estimates || [];
    const builds = snap.builds || [];
    const shipments = snap.shipments || [];

    const woSelectHtml = builds.length
      ? `<select name="work_order_id" class="input" required>
           <option value="">Select built work order…</option>
           ${builds
             .map(
               (b) =>
                 `<option value="${esc(b.work_order_id)}">${esc(b.work_order_id)} · ${esc(b.finished_part)} (${esc(b.revision)}, ${esc(fmtQty(b.units_built))} built)</option>`,
             )
             .join("")}
         </select>`
      : `<input name="work_order_id" type="text" class="input mono" placeholder="Work order ID" value="" required>`;

    const shipmentSelectHtml = `<select name="shipment_id" class="input">
      <option value="">No linked shipment (direct / service)</option>
      ${shipments
        .map(
          (s) =>
            `<option value="${esc(s.shipment_id)}" data-part="${esc(s.finished_part)}" data-units="${esc(s.units_shipped)}">${esc(s.shipment_id)} · ${esc(s.work_order_id)} · ${esc(s.finished_part)} (${esc(fmtQty(s.units_shipped))} shipped)</option>`,
        )
        .join("")}
    </select>`;

    return `
      <div class="card" style="margin-bottom: var(--card-gap);">
        <div class="card-header"><strong>Ship Built Goods (FIFO COGS)</strong> ${badge(`${shipments.length} shipment${shipments.length === 1 ? "" : "s"}`, "neutral")}</div>
        <div class="card-body" style="display:flex;flex-direction:column;gap:12px;">
          <form id="books-shipment-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(135px,1fr));gap:8px;align-items:end;">
            <label>Shipment ID<input name="shipment_id" type="text" class="input mono" placeholder="e.g. SHIP-001" value="" required></label>
            <label>Built Work Order${woSelectHtml}</label>
            <label>Date<input name="date" type="date" class="input" value="${esc(viewState.to)}" required></label>
            <label>Units<input name="units" type="text" class="input mono" placeholder="0" value="" required></label>
            <label>Serials (optional CSV)<input name="serials" type="text" class="input mono" placeholder="Optional, e.g. S01, S02" value=""></label>
            <button type="submit" class="btn btn-primary btn-sm" ${isPeriodClosed ? "disabled" : ""}>Record Shipment</button>
          </form>
          <table class="data-table">
            <thead><tr><th>Shipment</th><th>Work Order</th><th>Date</th><th>Part / Rev</th><th class="num">Units</th><th class="num">COGS</th><th>Serials</th></tr></thead>
            <tbody>
              ${
                shipments.length
                  ? shipments
                      .map(
                        (s) => `<tr>
                          <td class="mono">${esc(s.shipment_id)}</td>
                          <td class="mono">${esc(s.work_order_id)}</td>
                          <td class="mono">${esc(s.date)}</td>
                          <td class="mono">${esc(s.finished_part)} (${esc(s.revision)})</td>
                          <td class="num mono">${esc(fmtQty(s.units_shipped))}</td>
                          <td class="num">${moneyCell(s.total_cogs, ccy)}</td>
                          <td class="mono" style="font-size:0.76rem;">${esc((s.serials || []).join(", "))}</td>
                        </tr>`,
                      )
                      .join("")
                  : `<tr><td colspan="7" class="muted">No shipments recorded yet. Build finished units first, then ship them here to post FIFO COGS and link to an invoice.</td></tr>`
              }
            </tbody>
          </table>
        </div>
      </div>

      <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(340px,1fr));gap:var(--card-gap);margin-bottom:var(--card-gap);">
        <div class="card">
          <div class="card-header">
            <strong>Customer Invoices &amp; Domestic PDF</strong>
            ${badge(invReport.reconciles_to_gl ? "AR == GL 1200" : "AR mismatch", invReport.reconciles_to_gl ? "pass" : "danger")}
          </div>
          <div class="card-body" style="display:flex;flex-direction:column;gap:12px;">
            <form id="books-invoice-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(125px,1fr));gap:8px;align-items:end;">
              <label>Invoice ID<input name="invoice_id" type="text" class="input mono" placeholder="e.g. INV-1001" value="" required></label>
              <label>Date<input name="date" type="date" class="input" value="${esc(viewState.to)}" required></label>
              <label>Customer ID (optional)<input name="customer_id" type="text" class="input mono" placeholder="e.g. C-100" value=""></label>
              <label>Customer Name<input name="customer_name" type="text" class="input" placeholder="Customer name" value="" required></label>
              <label>Linked Shipment${shipmentSelectHtml}</label>
              <label>Part ID (optional)<input name="part_id" type="text" class="input mono" placeholder="Part number" value=""></label>
              <label>Description<input name="description" type="text" class="input" placeholder="Product or service" value="" required></label>
              <label>Qty<input name="quantity" type="text" class="input mono" placeholder="1" value="" required></label>
              <label>Unit Price<input name="unit_price" type="text" class="input mono" placeholder="0.00" value="" required></label>
              <label>Sales Tax<input name="tax_amount" type="text" class="input mono" placeholder="0.00" value=""></label>
              <label style="display:inline-flex;flex-direction:row;align-items:center;gap:6px;"><input type="checkbox" name="is_service"> Service Line</label>
              <button type="submit" class="btn btn-primary btn-sm" ${isPeriodClosed ? "disabled" : ""}>Create Invoice</button>
            </form>
            <table class="data-table">
              <thead><tr><th>Invoice / Customer</th><th class="num">Total</th><th class="num">Open</th><th>Status</th><th>Actions</th></tr></thead>
              <tbody>
                ${
                  invoices.length
                    ? invoices
                        .map((inv) => {
                          const isUnpaid = toNum(inv.open_amount, 0) > 1e-6;
                          return `<tr>
                            <td>
                              <div class="mono">${esc(inv.invoice_id)}${inv.shipment_id ? ` <span class="muted">· ${esc(inv.shipment_id)}</span>` : ""}</div>
                              <div class="muted" style="font-size:0.78rem;">${esc(inv.customer_name)}</div>
                              ${
                                isUnpaid && inv.payment_link_url
                                  ? `<div class="mono muted" style="font-size:0.72rem;">${esc(inv.payment_link_url)}</div>`
                                  : ""
                              }
                            </td>
                            <td class="num">${moneyCell(inv.grand_total, ccy)}</td>
                            <td class="num">${moneyCell(inv.open_amount, ccy)}</td>
                            <td>${badge(inv.status, booksTone(inv.status))}</td>
                            <td style="display:flex;gap:4px;flex-wrap:wrap;align-items:center;">
                              <a class="btn btn-subtle btn-sm" target="_blank" rel="noopener" href="${esc(api.booksInvoicePdfUrl(viewState.vault, inv.invoice_id))}">PDF</a>
                              ${
                                isUnpaid && !isPeriodClosed
                                  ? `<button type="button" class="btn btn-subtle btn-sm" data-pay-link="${esc(inv.invoice_id)}">Test Link</button>
                                     <button type="button" class="btn btn-primary btn-sm" data-collect-inv="${esc(inv.invoice_id)}" data-amount="${esc(inv.open_amount)}" data-deposit="1150">Collect (1150)</button>
                                     <button type="button" class="btn btn-subtle btn-sm" data-collect-inv="${esc(inv.invoice_id)}" data-amount="${esc(inv.open_amount)}" data-deposit="1100">Deposit (1100)</button>`
                                  : `<span class="muted" style="font-size:0.78rem;">${isUnpaid ? "Closed period" : "Paid"}</span>`
                              }
                            </td>
                          </tr>`;
                        })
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
              <label>Payout ID<input name="payout_id" type="text" class="input mono" placeholder="e.g. DEP-001" value="" required></label>
              <label>Date<input name="date" type="date" class="input" value="${esc(viewState.to)}" required></label>
              <label>Gross (if single)<input name="gross_collected" type="text" class="input mono" placeholder="0.00" value=""></label>
              <label>Fee (6200)<input name="fee_amount" type="text" class="input mono" placeholder="0.00" value="" required></label>
              <label>Net Deposit (1100)<input name="net_deposit" type="text" class="input mono" placeholder="0.00" value="" required></label>
              <label style="grid-column:1 / -1;">Optional Grouped Charges/Refunds JSON
                <textarea name="items_json" class="input mono" rows="2" placeholder='Optional: [{"item_id":"ch_1","kind":"charge","amount":"0.00","description":"Order"}]'></textarea>
              </label>
              <button type="submit" class="btn btn-primary btn-sm" ${isPeriodClosed ? "disabled" : ""}>Record Payout</button>
            </form>
            <div style="border-top:1px solid var(--line);padding-top:10px;">
              <strong style="font-size:0.86rem;">Bounded US Sales Tax Estimator</strong>
              <form id="books-tax-quote-form" style="display:flex;gap:8px;flex-wrap:wrap;margin-top:6px;align-items:end;">
                <label>State<input name="ship_to_state" type="text" class="input mono" style="width:68px;" placeholder="e.g. NE" value="" required></label>
                <label>City<input name="ship_to_city" type="text" class="input" style="width:110px;" placeholder="City" value="" required></label>
                <label>ZIP<input name="ship_to_postal_code" type="text" class="input mono" style="width:82px;" placeholder="ZIP" value="" required></label>
                <label>Subtotal<input name="subtotal" type="text" class="input mono" style="width:95px;" placeholder="0.00" value="" required></label>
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
            <label>Estimate ID<input name="estimate_id" type="text" class="input mono" placeholder="e.g. EST-1001" value="" required></label>
            <label>Date<input name="date" type="date" class="input" value="${esc(viewState.to)}" required></label>
            <label>Customer<input name="customer_name" type="text" class="input" placeholder="Customer name" value="" required></label>
            <label>Service Desc<input name="description" type="text" class="input" placeholder="Scope or service description" value="" required></label>
            <label>Amount<input name="unit_price" type="text" class="input mono" placeholder="0.00" value="" required></label>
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

  function renderBanking(snap, ccy, { isPeriodClosed }) {
    const rec = snap.reconcile || {};
    const lines = snap.stmtLines || [];
    const outstanding = Array.isArray(rec.outstanding_book_items) ? rec.outstanding_book_items : [];
    const bankAccounts = (snap.accounts || []).filter((a) => {
      const r = normEnum(a.role);
      return r === "bank" || r === "credit_card" || a.code === "1100" || a.code === "2050";
    });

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
              rec.is_reconciled && !rec.closed_reconciliation_id && !isPeriodClosed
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
                <label>Opening<input name="opening_balance" type="text" class="input mono" placeholder="0.00" value="" required></label>
                <label>Closing<input name="closing_balance" type="text" class="input mono" placeholder="0.00" value="" required></label>
                <label>Period End<input name="period_end" type="date" class="input" value="${esc(viewState.to)}" required></label>
              </div>
              <label>Upload Statement File (optional)<input id="books-stmt-file" type="file" class="input"></label>
              <label>Statement Content (re-importing exact file safely skips duplicates)
                <textarea name="raw_content" class="input mono" rows="4" placeholder="date,id,description,amount&#10;YYYY-MM-DD,REF1,Description,-10.00"></textarea>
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
                            if (isPeriodClosed) {
                              actionHtml = `<span class="muted">Closed period</span>`;
                            } else {
                              const catOptions = (snap.accounts || [])
                                .filter((a) => {
                                  const t = normEnum(a.account_type);
                                  return a.active && (t === "expense" || t === "revenue");
                                })
                                .map(
                                  (a) =>
                                    `<option value="${esc(a.code)}" ${a.code === "6210" ? "selected" : ""}>${esc(a.code)} · ${esc(a.name)}</option>`,
                                )
                                .join("");
                              actionHtml = cand
                                ? `<button type="button" class="btn btn-primary btn-sm" data-match-line="${esc(l.line_id)}" data-je="${esc(cand.journal_entry_id)}">Match ${esc(cand.reference || cand.journal_entry_id)}</button>`
                                : `<div style="display:inline-flex;gap:4px;align-items:center;flex-wrap:wrap;">
                                     <select class="input" style="width:auto;min-height:28px;padding:2px 6px;" data-line-cat-select="${esc(l.line_id)}">${catOptions || '<option value="6210">6210 · Bank Fees</option>'}</select>
                                     <button type="button" class="btn btn-subtle btn-sm" data-post-line="${esc(l.line_id)}">Post &amp; Match</button>
                                   </div>`;
                            }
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

  function renderBuildsAndClose(snap, ccy, { isPeriodClosed, periodStatus, activeYm }) {
    const builds = snap.builds || [];
    const positions = snap.stock?.positions || [];
    const quotes = snap.quotes || [];
    const marginTraces = Array.isArray(snap.dashboard?.margin_traces) ? snap.dashboard.margin_traces : [];

    const baselineSelectHtml = builds.length
      ? `<select name="baseline_work_order_id" class="input" required>
           ${builds.length > 1 ? `<option value="">Select build…</option>` : ""}
           ${builds.map((b) => `<option value="${esc(b.work_order_id)}">${esc(b.work_order_id)} · ${esc(b.finished_part)} (${esc(b.revision)})</option>`).join("")}
         </select>`
      : `<input name="baseline_work_order_id" type="text" class="input mono" placeholder="Work order ID" value="" required>`;

    const rawPositions = positions.filter((p) => String(p.inventory_class || "").toLowerCase().includes("raw"));
    const rawPartList = [...new Set(rawPositions.map((p) => p.part_id).filter(Boolean))];
    const rawLotList = [...new Set(rawPositions.map((p) => p.lot_id).filter(Boolean))];

    return `
      <div class="card" style="margin-bottom: var(--card-gap);">
        <div class="card-header"><strong>Record Production Build (Issue Raw Lot → Serialized Finished Goods)</strong></div>
        <div class="card-body">
          <form id="books-build-form" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(125px,1fr));gap:8px;align-items:end;">
            <label>Work Order ID<input name="work_order_id" type="text" class="input mono" placeholder="e.g. WO-001" value="" required></label>
            <label>Date<input name="date" type="date" class="input" value="${esc(viewState.to)}" required></label>
            <label>Component Part
              <input name="component_part" type="text" class="input mono" list="books-raw-parts" placeholder="Raw part ID" value="" required>
              <datalist id="books-raw-parts">${rawPartList.map((p) => `<option value="${esc(p)}"></option>`).join("")}</datalist>
            </label>
            <label>Component Lot
              <input name="component_lot" type="text" class="input mono" list="books-raw-lots" placeholder="Received lot ID" value="" required>
              <datalist id="books-raw-lots">${rawLotList.map((l) => `<option value="${esc(l)}"></option>`).join("")}</datalist>
            </label>
            <label>Finished Part<input name="finished_part" type="text" class="input mono" placeholder="Assembly part ID" value="" required></label>
            <label>Revision<input name="revision" type="text" class="input mono" placeholder="e.g. R1" value="" required></label>
            <label>Units<input name="units" type="text" class="input mono" placeholder="0" value="" required></label>
            <label>Comp Qty / Unit<input name="component_qty_per_unit" type="text" class="input mono" placeholder="1" value=""></label>
            <label>Serials (CSV)<input name="serials" type="text" class="input mono" placeholder="e.g. S01, S02" value="" required></label>
            <button type="submit" class="btn btn-primary btn-sm" ${isPeriodClosed ? "disabled" : ""}>Record Build</button>
          </form>
        </div>
      </div>

      <div class="card" style="margin-bottom: var(--card-gap);">
        <div class="card-header">
          <strong>Per-Build Revenue, Cost &amp; Gross Profit (Margin Traces)</strong>
          ${badge(`${marginTraces.length} build${marginTraces.length === 1 ? "" : "s"}`, "info")}
        </div>
        <div class="card-body">
          <table class="data-table">
            <thead>
              <tr>
                <th>Work Order / Rev</th>
                <th>Part / Lot / Serials</th>
                <th class="num">Built / Shipped</th>
                <th class="num">Unit Cost</th>
                <th class="num">Actual COGS</th>
                <th class="num">Invoiced Revenue</th>
                <th class="num">Gross Profit</th>
                <th class="num">Margin</th>
              </tr>
            </thead>
            <tbody>
              ${
                marginTraces.length
                  ? marginTraces
                      .map((tr) => {
                        const gpNum = toNum(tr.gross_profit, 0);
                        const marginTone = gpNum > 0 ? "pass" : gpNum < 0 ? "danger" : "neutral";
                        return `<tr>
                          <td>
                            <div class="mono"><strong>${esc(tr.work_order_id)}</strong></div>
                            <div class="muted" style="font-size:0.78rem;">Rev ${esc(tr.revision)}</div>
                          </td>
                          <td>
                            <div class="mono">${esc(tr.finished_part)} ← ${esc(tr.component_part)} (${esc(tr.component_lot)})</div>
                            <div class="muted mono" style="font-size:0.75rem;">${esc((tr.serials || []).join(", "))}</div>
                          </td>
                          <td class="num mono">${esc(fmtQty(tr.units_built))} / ${esc(fmtQty(tr.units_shipped))}</td>
                          <td class="num">${moneyCell(tr.actual_unit_cost, ccy)}</td>
                          <td class="num">${moneyCell(tr.actual_cogs, ccy)}</td>
                          <td class="num">
                            ${moneyCell(tr.invoiced_revenue, ccy)}
                            ${
                              Array.isArray(tr.invoice_ids) && tr.invoice_ids.length
                                ? `<div class="muted mono" style="font-size:0.74rem;">${esc(tr.invoice_ids.join(", "))}</div>`
                                : ""
                            }
                          </td>
                          <td class="num"><strong>${moneyCell(tr.gross_profit, ccy)}</strong></td>
                          <td class="num">${tr.gross_margin_pct ? badge(fmtMarginPct(tr.gross_margin_pct), marginTone) : "—"}</td>
                        </tr>`;
                      })
                      .join("")
                  : `<tr><td colspan="8" class="muted">No build-to-sale margin traces recorded in this vault yet.</td></tr>`
              }
            </tbody>
          </table>
        </div>
      </div>

      <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(340px,1fr));gap:var(--card-gap);margin-bottom:var(--card-gap);">
        <div class="card">
          <div class="card-header"><strong>On-Hand Inventory &amp; FIFO Valuation</strong> ${badge(snap.stock?.reconciles_to_gl ? "Stock == GL" : "mismatch", snap.stock?.reconciles_to_gl ? "pass" : "danger")}</div>
          <div class="card-body">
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
              <label>Quote Date<input name="date" type="date" class="input" value="${esc(nextMonthFirstDay(viewState.to))}" required></label>
              <label>Baseline Build${baselineSelectHtml}</label>
              <label>Proposed Rev<input name="proposed_revision" type="text" class="input mono" placeholder="e.g. R2" value="" required></label>
              <label>Proposed Part<input name="proposed_part_id" type="text" class="input mono" placeholder="Part ID" value="" required></label>
              <label>Next Run Units<input name="planned_units" type="text" class="input mono" placeholder="0" value="" required></label>
              <label>Quoted Unit Cost<input name="proposed_unit_price" type="text" class="input mono" placeholder="0.00" value="" required></label>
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
        <div class="card-header">
          <strong>Month Close, Accountant Package &amp; Portable Vault Restore</strong>
          ${badge(`Period ${activeYm}: ${humanStatusLabel(periodStatus)}`, booksTone(periodStatus))}
        </div>
        <div class="card-body" style="display:flex;flex-wrap:wrap;gap:12px;align-items:center;justify-content:space-between;">
          <div style="display:flex;flex-wrap:wrap;gap:8px;align-items:center;">
            <button type="button" id="books-close-month-btn" class="btn btn-primary btn-sm" ${isPeriodClosed ? "disabled" : ""}>
              ${isPeriodClosed ? `Month Closed (${esc(activeYm)})` : `Close Month (${esc(activeYm)})`}
            </button>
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
      // Require fresh owner confirmation after every company switch.
      viewState.confirmed = false;
      viewState.lastError = null;
      viewState.lastNotice = null;
      viewState.taxQuote = null;
      viewState.lastExport = null;
      viewState.lastPayroll = null;
      refresh();
    });
    container.querySelector("#books-toggle-create")?.addEventListener("click", () => {
      viewState.showCreateVault = !viewState.showCreateVault;
      renderShell(vaults, snap);
      bindEvents(vaults, snap);
    });
    container.querySelector("#books-owner-confirm")?.addEventListener("change", (e) => {
      viewState.confirmed = Boolean(e.target.checked);
      if (viewState.confirmed) {
        const bar = container.querySelector("#books-signoff-bar");
        bar?.classList?.remove("books-signoff-highlight");
      }
    });
    container.querySelector("#books-run-sample")?.addEventListener("click", () => {
      runSeparateFictionalSampleCompany();
    });
    container.querySelectorAll("[data-books-tab]").forEach((btn) => {
      btn.addEventListener("click", () => {
        viewState.tab = btn.dataset.booksTab;
        refresh();
      });
    });
    container.querySelector("#books-period-jump")?.addEventListener("change", (e) => {
      const ym = String(e.target.value || "");
      if (/^\d{4}-\d{2}$/.test(ym)) {
        const [y, m] = ym.split("-").map(Number);
        const r = monthRange(y, m);
        viewState.from = r.from;
        viewState.to = r.to;
        viewState.autoPeriodNote = "";
        if (viewState.vault) viewState.manualDateVaults.add(viewState.vault);
        refresh();
      }
    });
    container.querySelector("#books-from")?.addEventListener("change", (e) => {
      viewState.from = e.target.value;
      viewState.autoPeriodNote = "";
      if (viewState.vault) viewState.manualDateVaults.add(viewState.vault);
      refresh();
    });
    container.querySelector("#books-to")?.addEventListener("change", (e) => {
      viewState.to = e.target.value;
      viewState.autoPeriodNote = "";
      if (viewState.vault) viewState.manualDateVaults.add(viewState.vault);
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
      await runMutation(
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
        {
          resetVaultAfter: true,
          onSuccess: () => {
            viewState.vault = slug;
            viewState.showCreateVault = false;
            viewState.manualDateVaults.delete(slug);
          },
        },
      );
    });

    // Opening Balance
    container.querySelector("#books-opening-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const amt = String(fd.get("amount") || "").trim();
      await runMutation(
        "books.opening.record",
        {
          vault: viewState.vault,
          entry_id: String(fd.get("entry_id") || "").trim(),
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
          from_account: String(fd.get("from_account") || "").trim(),
          to_account: String(fd.get("to_account") || "").trim(),
          amount: String(fd.get("amount") || "").trim(),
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
          account_type: String(fd.get("account_type") || "expense"),
          role: String(fd.get("role") || "expense"),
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
          date: String(fd.get("date") || viewState.to),
          vendor_id: String(fd.get("vendor_id") || "").trim(),
          vendor_name: String(fd.get("vendor_name") || "").trim(),
          part_id: String(fd.get("part_id") || "").trim(),
          description: `Purchase ${fd.get("part_id")}`,
          quantity: String(fd.get("quantity") || "").trim(),
          unit_price: String(fd.get("unit_price") || "").trim(),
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
          date: String(fd.get("date") || viewState.to),
          lot_id: String(fd.get("lot_id") || "").trim(),
          quantity: String(fd.get("quantity") || "").trim(),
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
          date: String(fd.get("date") || viewState.to),
          vendor_id: String(fd.get("vendor_id") || "").trim(),
          vendor_name: String(fd.get("vendor_name") || "").trim(),
          printed_reference: String(fd.get("printed_reference") || "").trim(),
          receipt_id: recId || null,
          offset_account: recId ? null : offAcct || "6320",
          description: "Vendor bill",
          amount: String(fd.get("amount") || "").trim(),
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
          filename: String(fd.get("filename") || "").trim(),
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
      await runMutation(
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
              gross_wages: String(fd.get("gross_wages") || "").trim(),
              employer_taxes: String(fd.get("employer_taxes") || "").trim(),
              employee_withholdings: String(fd.get("employee_withholdings") || "").trim(),
              net_pay: net,
            },
          ],
          tax_remittance_date: payDate,
        },
        "Imported external payroll register",
        {
          onSuccess: (res) => {
            viewState.lastPayroll = res;
          },
        },
      );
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

    // Record Build (WO), Record Shipment, Invoices, Estimates, Collection, Payout, Tax Quote
    container.querySelector("#books-build-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const serials = String(fd.get("serials") || "")
        .split(/[\s,;]+/)
        .map((s) => s.trim())
        .filter(Boolean);
      await runMutation(
        "books.builds.record",
        {
          vault: viewState.vault,
          work_order_id: String(fd.get("work_order_id") || "").trim(),
          date: String(fd.get("date") || viewState.to),
          component_part: String(fd.get("component_part") || "").trim(),
          component_lot: String(fd.get("component_lot") || "").trim(),
          finished_part: String(fd.get("finished_part") || "").trim(),
          revision: String(fd.get("revision") || "").trim(),
          units: String(fd.get("units") || "").trim(),
          component_qty_per_unit: String(fd.get("component_qty_per_unit") || "1").trim() || "1",
          serials,
        },
        "Recorded production build",
      );
    });
    container.querySelector("#books-shipment-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const serialsRaw = String(fd.get("serials") || "").trim();
      const serials = serialsRaw
        ? serialsRaw
            .split(/[\s,;]+/)
            .map((s) => s.trim())
            .filter(Boolean)
        : [];
      const payload = {
        vault: viewState.vault,
        shipment_id: String(fd.get("shipment_id") || "").trim(),
        work_order_id: String(fd.get("work_order_id") || "").trim(),
        date: String(fd.get("date") || viewState.to),
        units: String(fd.get("units") || "").trim(),
      };
      if (serials.length) {
        payload.serials = serials;
      }
      await runMutation("books.shipments.record", payload, "Recorded shipment & FIFO COGS");
    });
    container
      .querySelector('#books-invoice-form select[name="shipment_id"]')
      ?.addEventListener("change", (e) => {
        const opt = e.target.selectedOptions?.[0];
        const form = e.target.closest("form");
        if (!opt || !form || !opt.value) return;
        const partInput = form.querySelector('input[name="part_id"]');
        const qtyInput = form.querySelector('input[name="quantity"]');
        if (partInput && !partInput.value.trim() && opt.dataset.part) {
          partInput.value = opt.dataset.part;
        }
        if (qtyInput && !qtyInput.value.trim() && opt.dataset.units) {
          qtyInput.value = opt.dataset.units;
        }
      });
    container.querySelector("#books-invoice-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const custName = String(fd.get("customer_name") || "").trim();
      const explicitCustId = String(fd.get("customer_id") || "").trim();
      const custId =
        explicitCustId || `C-${custName.replace(/[^A-Za-z0-9]/g, "").slice(0, 12).toUpperCase() || "CUST"}`;
      const shipmentId = String(fd.get("shipment_id") || "").trim() || null;
      const isService = Boolean(fd.get("is_service"));
      const partId = isService ? "" : String(fd.get("part_id") || "").trim();
      await runMutation(
        "books.invoices.create",
        {
          vault: viewState.vault,
          invoice_id: String(fd.get("invoice_id") || "").trim(),
          date: String(fd.get("date") || viewState.to),
          customer_id: custId,
          customer_name: custName,
          shipment_id: shipmentId,
          lines: [
            {
              part_id: partId,
              description: String(fd.get("description") || "").trim(),
              quantity: String(fd.get("quantity") || "").trim(),
              unit_price: String(fd.get("unit_price") || "").trim(),
              is_service: isService,
            },
          ],
          tax_amount: String(fd.get("tax_amount") || "0").trim() || "0",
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
        const depositAcct = btn.dataset.deposit || "1150";
        runMutation(
          "books.payments.collect",
          {
            vault: viewState.vault,
            payment_id: `PAY-${btn.dataset.collectInv}`,
            invoice_id: btn.dataset.collectInv,
            date: viewState.to,
            amount: btn.dataset.amount,
            deposit_account: depositAcct,
            reference: `Payment ${btn.dataset.collectInv}`,
          },
          `Collected ${btn.dataset.collectInv} into ${depositAcct}`,
        );
      });
    });
    container.querySelector("#books-payout-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const itemsRaw = String(fd.get("items_json") || "").trim();
      let items = [];
      if (itemsRaw) {
        try {
          const parsed = JSON.parse(itemsRaw);
          if (!Array.isArray(parsed)) throw new Error("Grouped items JSON must be an array");
          items = parsed;
        } catch (parseErr) {
          setInlineFeedback(
            container,
            banner({ tone: "danger", title: "Invalid Grouped Items JSON", message: parseErr.message }),
          );
          return;
        }
      }
      const grossRaw = String(fd.get("gross_collected") || "").trim();
      const payload = {
        vault: viewState.vault,
        payout_id: String(fd.get("payout_id") || "").trim(),
        date: String(fd.get("date") || viewState.to),
        bank_account: "1100",
        processor_account: "1150",
        fee_account: "6200",
        fee_amount: String(fd.get("fee_amount") || "").trim(),
        net_deposit: String(fd.get("net_deposit") || "").trim(),
        reference: "Processor payout",
      };
      if (items.length) {
        payload.items = items;
        payload.direct_revenue_account = "4000";
      } else if (grossRaw) {
        payload.gross_collected = grossRaw;
      }
      await runMutation("books.payments.payout", payload, "Recorded processor payout");
    });
    container.querySelector("#books-tax-quote-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const stCode = String(fd.get("ship_to_state") || "").trim().toUpperCase();
      try {
        viewState.taxQuote = await api.booksOp("books.tax.quote", {
          vault: viewState.vault,
          date: viewState.to,
          ship_to_state: stCode,
          ship_to_city: String(fd.get("ship_to_city") || "").trim(),
          ship_to_postal_code: String(fd.get("ship_to_postal_code") || "").trim(),
          ship_to_country: "US",
          subtotal: String(fd.get("subtotal") || "").trim(),
          nexus_states: [stCode],
        });
        await refresh();
      } catch (err) {
        setInlineFeedback(container, errorBanner(err, { context: "Tax Quote Error" }));
      }
    });
    container.querySelector("#books-estimate-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const custName = String(fd.get("customer_name") || "").trim();
      await runMutation(
        "books.estimates.create",
        {
          vault: viewState.vault,
          estimate_id: String(fd.get("estimate_id") || "").trim(),
          date: String(fd.get("date") || viewState.to),
          customer_id: `C-${custName.replace(/[^A-Za-z0-9]/g, "").slice(0, 12).toUpperCase() || "EST"}`,
          customer_name: custName,
          lines: [
            {
              part_id: "",
              description: String(fd.get("description") || "").trim(),
              quantity: "1",
              unit_price: String(fd.get("unit_price") || "").trim(),
              is_service: true,
            },
          ],
        },
        "Created customer estimate",
      );
    });

    // Banking & Reconciliation
    container.querySelector("#books-stmt-file")?.addEventListener("change", async (e) => {
      const file = e.target.files?.[0];
      if (!file) return;
      const form = container.querySelector("#books-import-stmt-form");
      if (form) {
        form.querySelector('textarea[name="raw_content"]').value = await file.text();
      }
    });
    container.querySelector("#books-import-stmt-form")?.addEventListener("submit", async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const pEnd = String(fd.get("period_end") || viewState.to);
      const fmt = String(fd.get("format") || "csv");
      await runMutation(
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
          opening_balance: String(fd.get("opening_balance") || "").trim(),
          closing_balance: String(fd.get("closing_balance") || "").trim(),
        },
        "Imported bank statement",
        {
          onSuccess: (res) => {
            viewState.lastNotice = {
              tone: "pass",
              title: `Statement Import (${viewState.bankAccount})`,
              message: `Imported ${res.imported_count}, skipped ${res.duplicate_skipped_count} duplicates, updated ${res.updated_pending_count} pending, removed ${res.removed_pending_count} pending. Owner Sign-Off reset.`,
            };
          },
        },
      );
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
        const lineId = btn.dataset.postLine;
        const catSel = container.querySelector(`[data-line-cat-select="${lineId}"]`);
        const category = catSel?.value || btn.dataset.cat || "6210";
        runMutation(
          "books.statements.create_and_match",
          {
            vault: viewState.vault,
            line_id: lineId,
            category_account: category,
            memo: "Statement entry posted by owner",
          },
          `Posted statement line to ${category} & matched`,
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
          date: String(fd.get("date") || nextMonthFirstDay(viewState.to)),
          baseline_work_order_id: String(fd.get("baseline_work_order_id") || "").trim(),
          proposed_revision: String(fd.get("proposed_revision") || "").trim(),
          proposed_part_id: String(fd.get("proposed_part_id") || "").trim(),
          planned_units: String(fd.get("planned_units") || "").trim(),
          proposed_unit_price: String(fd.get("proposed_unit_price") || "").trim(),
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
      await runMutation(
        "books.export.accountant",
        {
          vault: viewState.vault,
          from: viewState.from,
          to: viewState.to,
          export_name: `${viewState.vault}-accountant-${viewState.to.slice(0, 7)}`,
        },
        "Exported accountant package + portable vault backup",
        {
          onSuccess: (res) => {
            viewState.lastExport = res;
          },
        },
      );
    });
    container.querySelector("#books-export-restore-btn")?.addEventListener("click", async () => {
      if (!viewState.confirmed) {
        viewState.lastNotice = {
          tone: "warn",
          title: "Fresh Owner Sign-Off Required",
          message: "Check Owner Sign-Off to export and verify a restored copy in a fresh vault.",
        };
        setInlineFeedback(container, banner(viewState.lastNotice), { highlightSignOff: true });
        return;
      }
      const archiveName = `${viewState.vault}-verify.tar.gz`;
      const destVault = `${viewState.vault}-restored-${Date.now().toString(36).slice(-4)}`;
      try {
        await api.booksOp("books.vault.export", {
          vault: viewState.vault,
          archive_name: archiveName,
          confirmed: true,
        });
        const rest = await api.booksOp("books.vault.restore", {
          archive_name: archiveName,
          dest_vault: destVault,
          confirmed: true,
        });
        resetSignOff(container);
        if (rest) {
          viewState.vault = destVault;
          viewState.manualDateVaults.delete(destVault);
          viewState.lastNotice = {
            tone: "pass",
            title: `Restored and verified in fresh vault '${destVault}'`,
            message: "SHA-256 manifest and Trial Balance verified. Owner Sign-Off has been reset.",
          };
          toast?.(`Verified restore in '${destVault}'`, "pass");
          await refresh();
        }
      } catch (err) {
        resetSignOff(container);
        setInlineFeedback(container, errorBanner(err, { context: "Backup / Restore Failed" }));
      }
    });
  }

  await refresh();
  return () => {};
}
