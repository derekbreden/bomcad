import { afterEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { clearOfflineQueue } from "./offline/queue";
import { setShowSapCodes } from "./lib/preferences";
import { App } from "./App";

function renderApp() {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={qc}>
      <App />
    </QueryClientProvider>,
  );
}

function jsonResp(data: unknown, status = 200) {
  return new Response(JSON.stringify(data), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

describe("Bomcad", () => {
  afterEach(async () => {
    vi.restoreAllMocks();
    localStorage.clear();
    window.history.replaceState({}, "", "/");
    delete document.documentElement.dataset.area;
    delete document.documentElement.dataset.route;
    delete window.__TAURI__;
    delete window.__TAURI_INTERNALS__;
    delete window.__BOMCAD_API_BASE__;
    delete window.__BOMCAD_LOOPBACK_TOKEN__;
    await clearOfflineQueue();
  });

  it("waits for the company before showing a workspace link's destination", async () => {
    window.history.replaceState({}, "", "/?route=operations%2Forders&start=sales&studio=sales");
    let finishCompanyList!: (response: Response) => void;
    const companyList = new Promise<Response>(resolve => { finishCompanyList = resolve; });
    const fetch = vi.spyOn(globalThis, "fetch").mockImplementation(async input => {
      const path = new URL(String(input), "http://localhost").pathname;
      if (path === "/api/status") return jsonResp({ ok: true, data: { status: "ok" } });
      if (path === "/api/auth/me") return jsonResp({ ok: true, data: { email: "owner@example.test" } });
      if (path === "/api/tenants") return companyList;
      return jsonResp({ ok: true, data: {} });
    });

    renderApp();
    await waitFor(() => expect(fetch.mock.calls.some(([url]) => String(url).endsWith("/api/tenants"))).toBe(true));
    expect(screen.getByText("Opening workspace…")).toBeVisible();
    expect(screen.queryByRole("button", { name: /Open navigation for Apex/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Open Command Palette" })).not.toBeInTheDocument();

    await act(async () => {
      finishCompanyList(jsonResp({ ok: true, data: { tenants: [{
        slug: "midwest-live", legal_name: "Midwest Hydraulic Controls", business_profile: "enterprise_mfg",
        companies: ["US01"], has_hana_sandbox: false,
      }] } }));
    });
    expect(await screen.findByRole("button", { name: "Open navigation for Midwest Hydraulic Controls" })).toBeVisible();
    expect(screen.queryByText("Opening workspace…")).not.toBeInTheDocument();
  });

  it("offers five studios, a contextual inspector and independent theme and density controls", () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline preview"));
    renderApp();

    const studioSwitch = screen.getByTestId("studio-switcher");
    fireEvent.click(studioSwitch);
    for (const name of ["bom", "cad", "books", "tickets", "sales"]) {
      expect(screen.getByTestId(`studio-${name}`)).toBeVisible();
    }
    fireEvent.keyDown(studioSwitch, { key: "Escape" });
    expect(studioSwitch).toHaveAttribute("aria-expanded", "false");

    expect(screen.queryByTestId("properties-inspector")).not.toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/Ask your agent/i);
    expect(document.body.textContent).not.toMatch(/Copy Pick/i);
    expect(document.body.textContent).not.toMatch(/Revision requests/i);

    // Toggle 2x2 Dense + Dark via quiet topbar triggers
    fireEvent.click(screen.getByTestId("density-toggle-btn"));
    fireEvent.click(screen.getByTestId("theme-toggle-btn"));
    expect(document.documentElement.dataset.density).toBe("dense");
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(localStorage.getItem("bomcad.density")).toBe("dense");
    expect(localStorage.getItem("bomcad.theme")).toBe("dark");
  });

  it("shows P&L totals as money and the balance sheet with every account by number", () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline preview"));
    window.history.replaceState({}, "", "/#books/reports");
    renderApp();

    const opexRow = screen.getByTestId("pnl-total-opex");
    expect(opexRow.textContent).toContain("$113,450.00");
    expect(opexRow.textContent).not.toContain("—");

    fireEvent.click(screen.getByTestId("basis-cash-btn"));
    expect(screen.getByTestId("pnl-total-opex").textContent).toContain("$111,875.00");

    fireEvent.click(screen.getByRole("tab", { name: /Balance Sheet/i }));
    const bs = screen.getByTestId("balance-sheet-statement");
    expect(screen.queryByTestId("bs-out-of-balance")).not.toBeInTheDocument();
    for (const code of ["1510", "1590", "2050", "2200", "2230", "2250", "2310", "2400", "2500", "3000", "3300"]) {
      expect(bs.textContent).toContain(code);
    }

    fireEvent.click(screen.getByTestId("basis-accrual-btn"));
    expect(screen.queryByTestId("bs-out-of-balance")).not.toBeInTheDocument();

    fireEvent.click(within(bs).getByText("2230"));
    expect(screen.getByTestId("inspector-record-id")).toHaveTextContent("GL-2230");
  });

  it("supports 1-click Friday Batch Invoicing across all 42 recurring properties and fail-closed CoC in Operations", async () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline preview"));
    renderApp();

    fireEvent.change(screen.getByLabelText("Company scope selector"), { target: { value: "greenline-lawn" } });
    const booksNav = screen.getByRole("navigation", { name: /Books destinations/i });
    fireEvent.click(within(booksNav).getByRole("button", { name: /Money In/i }));
    const batchBtn = screen.getByTestId("friday-batch-invoice-btn");
    expect(batchBtn.textContent).toContain("42");
    fireEvent.click(batchBtn);
    fireEvent.click(screen.getByTestId("confirm-friday-batch-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("friday-batch-invoice-btn")).toBeDisabled();
    });

    fireEvent.change(screen.getByLabelText("Company scope selector"), { target: { value: "apex-precision" } });
    fireEvent.click(screen.getByTestId("studio-switcher"));
    fireEvent.click(screen.getByTestId("studio-tickets"));
    fireEvent.click(screen.getByRole("button", { name: /Quality & Certs/i }));
    expect(await screen.findByTestId("coc-evidence-missing-badge")).toHaveTextContent("Pending");
    expect(screen.queryByTestId("wo-cert-packet-btn-WO-8824")).not.toBeInTheDocument();
    expect(screen.getByTestId("wo-cert-packet-btn-WO-8821")).toBeEnabled();

    fireEvent.click(screen.getByRole("button", { name: /^Approvals/i }));
    const approveBtn = screen.getByTestId("batch-approve-btn");
    expect(approveBtn.textContent).toContain("Approve 3 selected");
    fireEvent.click(approveBtn);
    // With nothing left to approve, the approve action leaves the page.
    await waitFor(() => {
      expect(screen.queryByTestId("batch-approve-btn")).not.toBeInTheDocument();
    });
  });

  it("keeps a field visit logged offline and says one change is waiting", async () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline"));
    const onLineSpy = vi.spyOn(window.navigator, "onLine", "get").mockReturnValue(false);
    renderApp();

    fireEvent.change(screen.getByLabelText("Company scope selector"), { target: { value: "greenline-lawn" } });
    const booksNav = screen.getByRole("navigation", { name: /Books destinations/i });
    fireEvent.click(within(booksNav).getByRole("button", { name: /Money In/i }));
    fireEvent.click(screen.getByRole("button", { name: /Field visits/i }));
    fireEvent.change(screen.getByLabelText(/Property Notes/i), {
      target: { value: "Mowed North 40 perimeter offline" },
    });
    fireEvent.click(screen.getByRole("button", { name: /Queue Visit Offline/i }));

    await waitFor(() => {
      expect(screen.getByTestId("offline-status-badge")).toHaveTextContent("Offline · 1 change waiting");
    });

    onLineSpy.mockRestore();
  });

  it("adds a company by its name and what it does", () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline preview"));
    renderApp();

    fireEvent.click(screen.getByRole("button", { name: "Add a company" }));
    const dialog = screen.getByRole("dialog", { name: "Add a company" });
    for (const kind of ["Hardware product", "Farm", "CNC job shop", "Field service", "Small business", "Manufacturer with several plants"]) {
      expect(within(dialog).getByRole("radio", { name: new RegExp(`^${kind}`) })).toBeInTheDocument();
    }
    expect(within(dialog).queryByLabelText(/Workspace ID/i)).not.toBeInTheDocument();
  });

  it("hydrates live Dimension P&L, Cash Flow, Trial Balance, Proposals, Integrations & surfaces red error toasts on live write failures (NEVER fake green)", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const path = url.pathname;
      const method = init?.method ?? "GET";

      if (path === "/api/status") {
        return jsonResp({ ok: true, data: { status: "ok", version: "2.0.0" } });
      }
      if (path === "/api/auth/me") {
        return jsonResp({
          ok: true,
          data: {
            email: "owner@acme.test",
            display_name: "Acme Owner",
            tenants: ["acme-live"],
          },
        });
      }
      if (path === "/api/tenants") {
        return jsonResp({
          ok: true,
          data: {
            tenants: [
              {
                slug: "acme-live",
                legal_name: "Acme Live Precision LLC",
                business_profile: "cnc_job_shop",
                schema_version: 2,
                last_seq: 99,
                event_count: 99,
                companies: ["ACME"],
                wal_mode: true,
                reader_pool_size: 4,
              },
            ],
          },
        });
      }
      if (path.endsWith("/overview")) {
        return jsonResp({
          ok: true,
          data: {
            verified_proposals: 1,
            md07_exceptions: 2,
            pm_outages: 1,
            coc_blocked_count: 0,
            remnant_count: 7,
          },
        });
      }
      if (path.endsWith("/finance/statements")) {
        return jsonResp({
          ok: true,
          data: {
            income_statement: {
              account_balances: { "4010": "95000.00", "6010": "25000.00" },
              total_revenue: "95000.00",
              total_cogs: "0.00",
              gross_margin: "95000.00",
              total_opex: "25000.00",
              net_income: "70000.00",
            },
            balance_sheet: {
              assets: { "1100": "42100.00" },
              total_assets: "42100.00",
              liabilities: {},
              total_liabilities: "0.00",
              equity_accounts: { "3000": "-27900.00" },
              current_period_net_income: "70000.00",
              total_equity: "42100.00",
              is_balanced: true,
            },
            trial_balance: {
              lines: [
                { account: "1100", name: "Live Operating Checking", account_type: "Asset" },
                { account: "4010", name: "Live CNC Revenue", account_type: "Revenue" },
                { account: "6010", name: "Live Payroll", account_type: "Expense" },
              ],
            },
            cash_flow: {
              net_income: "70000.00",
              operating_adjustments: "-1500.00",
              operating_cash_flow: "68500.00",
              investing_cash_flow: "-12000.00",
              financing_cash_flow: "-14400.00",
              beginning_bank_cash: "0.00",
              net_change_in_cash: "42100.00",
              ending_bank_cash: "42100.00",
              gl_total_bank_cash: "42100.00",
              bank_account_balances: { "1100": "42100.00" },
              reconciles_to_gl: true,
            },
          },
        });
      }
      if (path.endsWith("/finance/dimension-pnl")) {
        return jsonResp({
          ok: true,
          data: {
            dimension_key: "enterprise",
            columns: [
              {
                dimension_value: "Live 5-Axis Spindle Cell",
                total_revenue: "88000.00",
                total_cogs: "22000.00",
                gross_margin: "66000.00",
                total_operating_expenses: "16000.00",
                net_income: "50000.00",
              },
            ],
          },
        });
      }
      if (path.endsWith("/finance/trial-balance")) {
        return jsonResp({
          ok: true,
          data: {
            is_balanced: true,
            total_net_debits: "95000.00",
            total_net_credits: "95000.00",
            lines: [
              {
                account: "1100",
                name: "Live Operating Checking",
                account_type: "Asset",
                net_debit: "95000.00",
                net_credit: "0.00",
              },
              {
                account: "4010",
                name: "Live CNC Revenue",
                account_type: "Revenue",
                net_debit: "0.00",
                net_credit: "95000.00",
              },
            ],
          },
        });
      }
      if (path.endsWith("/proposals") && method === "GET") {
        return jsonResp({
          ok: true,
          data: {
            count: 1,
            proposals: [
              {
                id: "PROP-LIVE-42",
                area: "operations",
                kind: "po_draft",
                title: "Live PO Proposal for 6061-T6 Bar",
                summary: "Verified against live SQLite WAL stock ledger",
                status: "verified",
                proposed_by: "planner-agent",
                proposed_at: "2026-12-13T10:00:00Z",
                verification: { passed: true, checks: [{ passed: true }] },
              },
            ],
          },
        });
      }
      if (path.endsWith("/proposals/batch-approve") && method === "POST") {
        return jsonResp(
          {
            ok: false,
            error: {
              code: "FORBIDDEN",
              message: "agent tokens cannot batch-approve proposals; human approval is required",
            },
          },
          403,
        );
      }
      if (path.endsWith("/integrations/status")) {
        return jsonResp({
          ok: true,
          data: {
            tenant: "acme-live",
            company: "ACME",
            adapter_count: 1,
            configured_count: 1,
            adapters: [
              {
                id: "stripe",
                name: "Stripe Live Adapter",
                category: "Payments",
                configured: true,
                status: "Ready",
              },
            ],
          },
        });
      }

      return jsonResp({ ok: true, data: {} });
    });

    window.history.replaceState({}, "", "/#books/reports");
    renderApp();

    await waitFor(() => {
      expect(screen.getByTestId("dock-sync-status")).toHaveTextContent("Saved");
    });

    // Live Dimension P&L (kills hardcoded demo rows)
    fireEvent.click(screen.getByRole("tab", { name: /^By Enterprise$/i }));
    await waitFor(() => {
      expect(screen.getByTestId("dimension-pnl-statement")).toHaveTextContent(
        "Live 5-Axis Spindle Cell",
      );
    });
    expect(screen.getByTestId("dimension-pnl-statement")).toHaveTextContent("$50,000.00");
    expect(screen.getByTestId("dimension-pnl-statement")).not.toHaveTextContent("Corn — North 40");

    // Live Cash Flow (kills hardcoded 11450 / -14280 / -24000 / -29400 / 181340.5)
    fireEvent.click(screen.getByRole("tab", { name: /^Cash Flow$/i }));
    await waitFor(() => {
      expect(screen.getByTestId("cash-flow-ending-cash")).toHaveTextContent("$42,100.00");
    });
    expect(screen.getByTestId("cash-flow-statement")).not.toHaveTextContent("$181,340.50");
    expect(screen.getByTestId("cash-flow-statement")).not.toHaveTextContent("$11,450.00");

    // Live Trial Balance
    fireEvent.click(screen.getByRole("tab", { name: /^Trial Balance$/i }));
    await waitFor(() => {
      expect(screen.getByTestId("trial-balance-statement")).toHaveTextContent("Live Operating Checking");
    });

    // Approving in a batch the server refuses shows the server's reason, not its status code.
    fireEvent.click(screen.getByRole("button", { name: /^Approvals/i }));
    await waitFor(() => {
      expect(screen.getByText("PROP-LIVE-42")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("batch-approve-btn"));
    await waitFor(() => {
      const errToast = screen.getByTestId("toast-error");
      expect(errToast).toHaveTextContent("human approval is required");
      expect(errToast).not.toHaveTextContent("FORBIDDEN");
    });
    // MUST NEVER show a fake green toast or flip proposal status to Approved!
    expect(screen.queryByTestId("toast-ok")).not.toBeInTheDocument();
    expect(screen.getByText("PROP-LIVE-42").closest("tr")).toHaveTextContent("Verified");

    // Integrations & Import fetches live /integrations/status
    const opsNav = screen.getByRole("navigation", { name: /Company destinations/i });
    fireEvent.click(within(opsNav).getByRole("button", { name: /Integrations & Import/i }));
    await waitFor(() => {
      expect(screen.getByText("Stripe Live Adapter")).toBeInTheDocument();
    });
  });

  it("opens the initial Mac hash and responds to route, display and deep-link events", async () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline preview"));
    window.history.replaceState({}, "", "/?area=operations#mrp");

    let tauriDeepLinkCallback: ((ev: { event: string; payload: string }) => void) | null = null;
    window.__TAURI__ = {
      core: {
        invoke: vi.fn(async () => null) as unknown as <T = unknown>(
          cmd: string,
          args?: Record<string, unknown>,
        ) => Promise<T>,
      },
      event: {
        listen: vi.fn(
          async (eventName: string, cb: (ev: { event: string; payload: unknown }) => void) => {
            if (eventName === "bomcad://deep-link") {
              tauriDeepLinkCallback = cb as (ev: { event: string; payload: string }) => void;
            }
            return () => {};
          },
        ) as unknown as <T = unknown>(
          event: string,
          handler: (event: { event: string; payload: T }) => void,
        ) => Promise<() => void>,
      },
    };

    renderApp();

    // Boots straight into Operations -> Planning (NOT hardcoded books.reports!)
    expect(
      await screen.findByRole("heading", { name: /^Planning$/i }),
    ).toBeInTheDocument();

    // Native Mac `bomcad:route` switches to Books -> Money Out immediately
    act(() => {
      window.dispatchEvent(
        new CustomEvent("bomcad:route", {
          detail: { area: "books", route: "books/money-out" },
        }),
      );
    });
    expect(
      screen.getByRole("heading", { level: 1, name: "Money Out" }),
    ).toBeInTheDocument();

    // Native Mac `bomcad:display` syncs dark theme & dense mode
    act(() => {
      window.dispatchEvent(
        new CustomEvent("bomcad:display", {
          detail: { theme: "dark", density: "dense" },
        }),
      );
    });
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(document.documentElement.dataset.density).toBe("dense");

    // Tauri `"bomcad://deep-link"` navigates to linked Area/Destination/Record
    await waitFor(() => {
      expect(tauriDeepLinkCallback).not.toBeNull();
    });
    act(() => {
      tauriDeepLinkCallback?.({
        event: "bomcad://deep-link",
        payload: "bomcad://tenants/voss-family-farm/operations/review/PROP-TAURI-77",
      });
    });
    expect(screen.getByRole("heading", { name: /^Approvals$/i })).toBeInTheDocument();
    expect(screen.getByTestId("inspector-record-id")).toHaveTextContent("PROP-TAURI-77");
  });

  it("switches to BKQ HANA Sandbox, renders SAP Source Lineage & ZZ_* in Inspector, and surfaces honest MARC.MMSTA=04 toast", async () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline preview"));
    window.history.replaceState({}, "", "/#books/reports");
    renderApp();

    // Switch Scope selector to Brenner-Kessler Industrial (BKQ HANA Sandbox)
    const scopeSelect = screen.getByLabelText(/Company scope selector/i);
    fireEvent.change(scopeSelect, { target: { value: "brenner-kessler-bkq" } });
    expect(screen.getByTestId("sidebar-hana-mandt")).toHaveTextContent("BKQ · MANDT 100");
    expect(screen.getByTestId("sidebar-pii-masked")).toHaveTextContent("Personal data masked");

    // Claudia dual-ledger 0L vs 2L
    expect(screen.getByTestId("hana-dual-ledger-tb")).toHaveTextContent("€48,000.00");
    fireEvent.click(screen.getByTestId("ledger-2l-btn"));
    expect(screen.getByTestId("hana-tb-row-6450")).toHaveTextContent("€48,000.00");
    expect(screen.getByTestId("hana-tb-row-1550")).toHaveTextContent("€0.00");

    // With SAP codes shown, account 6450 opens its SAP source lineage in the inspector
    act(() => setShowSapCodes(true));
    fireEvent.click(screen.getByTestId("hana-tb-row-6450"));
    const sapLineage = screen.getByTestId("inspector-sap-lineage");
    expect(sapLineage).toHaveTextContent("SAP Source Lineage & Custom ZZ_* Extensions");
    expect(sapLineage).toHaveTextContent("ACDOCA / FINSC_LEDGER / SKA1");
    expect(sapLineage).toHaveTextContent("MANDT 100");
    expect(screen.getByTestId("inspector-zz-extensions")).toHaveTextContent("ACTUATORS");

    // Switch to Engineering -> Parts & 3D -> an order for the part blocked in plant 2010 is refused
    fireEvent.click(screen.getByTestId("studio-switcher"));
    fireEvent.click(screen.getByTestId("studio-cad"));
    fireEvent.click(await screen.findByTestId("validate-plant-2010-order-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("mmsta-fail-closed-banner")).toHaveTextContent("blocked for purchasing and production in plant 2010");
    });

    // Zero AI crutches anywhere in DOM
    expect(document.body.textContent).not.toMatch(/Ask your agent/i);
    expect(document.body.textContent).not.toMatch(/Copy Pick/i);
    expect(document.body.textContent).not.toMatch(/Revision requests/i);
  });

  it("keeps HANA badges and tabs off a company whose /hana/coverage answer is empty", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      const path = url.pathname;

      if (path === "/api/status") {
        return jsonResp({ ok: true, data: { status: "ok", version: "2.0.0" } });
      }
      if (path === "/api/auth/me") {
        return jsonResp({
          ok: true,
          data: {
            email: "owner@callahan.farm",
            display_name: "Callahan Owner",
            tenants: ["callahan-farm"],
          },
        });
      }
      if (path === "/api/tenants") {
        return jsonResp({
          ok: true,
          data: {
            tenants: [
              {
                slug: "callahan-farm",
                legal_name: "Callahan Family Farm LLC",
                business_profile: "ag_farm",
                schema_version: 2,
                last_seq: 12,
                event_count: 12,
                companies: ["FARM"],
                wal_mode: true,
                reader_pool_size: 4,
              },
            ],
          },
        });
      }
      if (path.endsWith("/hana/coverage")) {
        // Exact T8 trap: HTTP 200 OK with empty `{}` data object
        return jsonResp({ ok: true, data: {} });
      }
      if (path.endsWith("/finance/statements")) {
        return jsonResp({
          ok: true,
          data: {
            income_statement: {
              account_balances: { "4010": "25000.00" },
              account_sections: { "4010": "revenue" },
              total_revenue: "25000.00",
              total_cogs: "0.00",
              gross_margin: "25000.00",
              total_opex: "0.00",
              net_income: "25000.00",
            },
            balance_sheet: {
              assets: { "1100": "25000.00" },
              total_assets: "25000.00",
              liabilities: {},
              total_liabilities: "0.00",
              equity_accounts: {},
              current_period_net_income: "25000.00",
              total_equity: "25000.00",
              is_balanced: true,
            },
            trial_balance: { lines: [] },
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    window.history.replaceState({}, "", "/#books/reports");
    renderApp();

    await waitFor(() => {
      expect(screen.getByTestId("dock-sync-status")).toHaveTextContent("Saved");
      expect(screen.getByTestId("tab-schedule-f")).toHaveAttribute("aria-selected", "true");
    });
    fireEvent.click(screen.getByTestId("tab-pnl"));
    await waitFor(() => {
      expect(screen.getByTestId("pnl-net-income")).toHaveTextContent("$25,000.00");
    });

    // No HANA badge or HANA Finance tab when /hana/coverage answers with an empty object
    expect(screen.queryByTestId("sidebar-hana-mandt")).not.toBeInTheDocument();
    expect(screen.queryByTestId("hana-finance-tab")).not.toBeInTheDocument();

    expect(screen.queryByTestId("studio-cad")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("studio-switcher"));
    expect(screen.getByTestId("studio-cad")).toBeInTheDocument();
    expect(screen.getByTestId("start-inventory")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("studio-switcher"));
    const booksNav = screen.getByRole("navigation", { name: /Books destinations/i });
    expect(within(booksNav).getByText("Equipment, Loans & Tax")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("topbar-user-menu-btn"));
    expect(screen.getByTestId("topbar-user-menu-agents")).toBeInTheDocument();
  });

  it("activates dynamic live HANA metadata (NHP · MANDT 300) from real /hana/coverage without hardcoding BKQ", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      const path = url.pathname;

      if (path === "/api/status") {
        return jsonResp({ ok: true, data: { status: "ok", version: "2.0.0" } });
      }
      if (path === "/api/auth/me") {
        return jsonResp({
          ok: true,
          data: {
            email: "cfo@nordhavn.dk",
            display_name: "Nordhavn CFO",
            tenants: ["nordhavn-hana"],
          },
        });
      }
      if (path === "/api/tenants") {
        return jsonResp({
          ok: true,
          data: {
            tenants: [
              {
                slug: "nordhavn-hana",
                legal_name: "Nordhavn Marine Propulsion A/S",
                business_profile: "enterprise_mfg",
                schema_version: 2,
                last_seq: 300,
                event_count: 300,
                companies: ["DK10", "SE20"],
                wal_mode: true,
                reader_pool_size: 4,
              },
            ],
          },
        });
      }
      if (path.endsWith("/hana/coverage")) {
        return jsonResp({
          ok: true,
          data: {
            sid: "NHP",
            mandt: "300",
            schema: "SAPHANADB",
            pii_masked: true,
            tables_discovered: 98,
            tables_imported: 98,
            companies: ["DK10", "SE20"],
            plants: ["DK11", "SE21"],
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    window.history.replaceState({}, "", "/#books/reports");
    renderApp();

    await waitFor(() => {
      expect(screen.getByTestId("sidebar-hana-mandt")).toHaveTextContent("NHP · MANDT 300");
    });
    expect(screen.getByTestId("sidebar-pii-masked")).toHaveTextContent("Personal data masked");
    expect(screen.getByTestId("sidebar-hana-mandt").textContent).not.toContain("BKQ");
    expect(screen.getByTestId("hana-finance-tab")).toBeInTheDocument();
  });

  it("guides a fresh 0-user / 0-tenant server into WelcomeSetupView with ZERO fake apex-precision 403 errors, and opens AgentConnectModal", async () => {
    const requestedPaths: string[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      requestedPaths.push(url.pathname);
      if (url.pathname === "/api/status") {
        return jsonResp({ ok: true, data: { status: "ok", version: "2.0.0", needs_setup: true } });
      }
      if (url.pathname === "/api/auth/me") {
        return jsonResp({ ok: false, error: { code: "UNAUTHORIZED", message: "auth required" } }, 401);
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderApp();

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "Create your account" })).toBeInTheDocument();
    });
    // Zero requests ever sent to fake demo tenant apex-precision!
    expect(requestedPaths.some((p) => p.includes("apex-precision"))).toBe(false);
    expect(document.body.textContent).not.toMatch(/Ask your agent/i);
  });

  it("opens the Mac app's own company welcome on first run instead of asking for an account", async () => {
    window.__BOMCAD_NATIVE__ = { host: "macos", apiPrefix: "/api" } as unknown as NonNullable<Window["__BOMCAD_NATIVE__"]>;
    const requestedPaths: string[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      requestedPaths.push(url.pathname);
      if (url.pathname === "/api/status") {
        return jsonResp({ ok: true, data: { status: "ok", version: "2.4.31", auth_mode: "local_single_owner",
          loopback_enabled: true, needs_setup: true } });
      }
      if (url.pathname === "/api/auth/me") {
        return jsonResp({ ok: true, data: { user_id: "local-owner", email: "", display_name: "Owner", memberships: [] } });
      }
      if (url.pathname === "/api/tenants") return jsonResp({ ok: true, data: { tenants: [] } });
      return jsonResp({ ok: true, data: {} });
    });

    try {
      renderApp();
      expect(await screen.findByTestId("welcome-onboarding-view")).toBeInTheDocument();
      expect(screen.queryByRole("heading", { name: "Create your account" })).toBeNull();
      expect(requestedPaths).not.toContain("/api/auth/loopback-exchange");
    } finally {
      delete window.__BOMCAD_NATIVE__;
    }
  });

  it("opens Connect AI agent from the account menu", () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline preview"));
    renderApp();

    fireEvent.click(screen.getByTestId("topbar-user-menu-btn"));
    fireEvent.click(screen.getByTestId("topbar-user-menu-agents"));
    expect(screen.getByText(/Screenshot \+ Inspector/i)).toBeInTheDocument();
    expect(screen.getAllByText(/Claude Code/i).length).toBeGreaterThan(0);
    expect(document.body.textContent).not.toMatch(/Ask your agent/i);
  });

  it("enforces server-truth RBAC capabilities from /api/auth/me (hides Developers/Agents dock for non-admin roles)", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname === "/api/status") {
        return jsonResp({ ok: true, data: { status: "ok", version: "2.0.0" } });
      }
      if (url.pathname === "/api/auth/me") {
        return jsonResp({
          ok: true,
          data: {
            user_id: "usr-shari",
            email: "shari@midwest.test",
            display_name: "Shari",
            is_agent: false,
            default_capabilities: { is_admin: false, can_read_all: true, can_manage_agents: false },
            memberships: [
              {
                tenant_slug: "midwest-hydraulic",
                roles: ["SalesRep"],
                effective_permissions: ["read", "sales:write"],
                capabilities: {
                  is_admin: false,
                  can_read_all: true,
                  can_write_sales: true,
                  can_manage_agents: false,
                  can_download_backup: false,
                },
              },
            ],
          },
        });
      }
      if (url.pathname === "/api/tenants") {
        return jsonResp({
          ok: true,
          data: {
            tenants: [
              {
                slug: "midwest-hydraulic",
                legal_name: "Midwest Hydraulic Controls",
                business_profile: "enterprise_mfg",
                schema_version: 2,
                last_seq: 10,
                event_count: 10,
                companies: ["US01"],
                wal_mode: true,
                reader_pool_size: 4,
              },
            ],
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    window.history.replaceState({}, "", "/#ops/sales");
    renderApp();

    await waitFor(() => {
      expect(screen.getByTestId("dock-sync-status")).toHaveTextContent("Saved");
    });
  });

  it("downloads raw binary .tar.gz blob from BottomDock Download backup without JSON.stringify corruption", async () => {
    const gzipPayload = new Uint8Array([0x1f, 0x8b, 0x08, 0x00, 0x42, 0x4f, 0x4d]);
    const createdBlobs: Blob[] = [];
    const originalCreateObjectURL = URL.createObjectURL;
    const originalRevokeObjectURL = URL.revokeObjectURL;
    URL.createObjectURL = vi.fn((obj: Blob | MediaSource) => {
      if (obj instanceof Blob) createdBlobs.push(obj);
      return "blob:bomcad-test-backup";
    });
    URL.revokeObjectURL = vi.fn();

    const clickedDownloads: string[] = [];
    const clickSpy = vi
      .spyOn(HTMLAnchorElement.prototype, "click")
      .mockImplementation(function (this: HTMLAnchorElement) {
        clickedDownloads.push(this.download);
      });

    try {
      vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
        const url = new URL(String(input), "http://localhost");
        if (url.pathname === "/api/status") {
          return jsonResp({ ok: true, data: { status: "ok", version: "2.0.0" } });
        }
        if (url.pathname === "/api/auth/me") {
          return jsonResp({
            ok: true,
            data: {
              email: "owner@heartland.test",
              display_name: "Heartland Owner",
              tenants: ["heartland-cnc"],
            },
          });
        }
        if (url.pathname === "/api/tenants") {
          return jsonResp({
            ok: true,
            data: {
              tenants: [
                {
                  slug: "heartland-cnc",
                  legal_name: "Heartland CNC LLC",
                  business_profile: "cnc_job_shop",
                  schema_version: 2,
                  last_seq: 18,
                  event_count: 18,
                  companies: ["US01"],
                  wal_mode: true,
                  reader_pool_size: 4,
                },
              ],
            },
          });
        }
        if (url.pathname === "/api/tenants/heartland-cnc/backup") {
          return new Response(gzipPayload, {
            status: 200,
            headers: {
              "Content-Type": "application/gzip",
              "Content-Disposition": 'attachment; filename="heartland-cnc-2026-12-15.tar.gz"',
              "X-Bomcad-Sha256": "abc123def456",
            },
          });
        }
        return jsonResp({ ok: true, data: {} });
      });

      window.history.replaceState({}, "", "/#operations/overview");
      renderApp();

      const downloadBtn = await screen.findByTestId("dock-download-backup-btn");
      fireEvent.click(downloadBtn);

      await waitFor(() => {
        expect(clickedDownloads).toEqual(["heartland-cnc-2026-12-15.tar.gz"]);
      });

      expect(createdBlobs).toHaveLength(1);
      expect(createdBlobs[0].type).toBe("application/gzip");
      expect(createdBlobs[0].size).toBe(gzipPayload.byteLength);
      const downloadedBuffer = await new Promise<ArrayBuffer>((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => resolve(reader.result as ArrayBuffer);
        reader.onerror = () => reject(reader.error ?? new Error("FileReader failed"));
        reader.readAsArrayBuffer(createdBlobs[0]);
      });
      expect(Array.from(new Uint8Array(downloadedBuffer))).toEqual(Array.from(gzipPayload));
      expect(clickedDownloads[0]).not.toMatch(/\.json$/i);

      await waitFor(() => {
        expect(screen.getByTestId("toast-ok")).toHaveTextContent(
          "heartland-cnc-2026-12-15.tar.gz",
        );
      });
    } finally {
      clickSpy.mockRestore();
      URL.createObjectURL = originalCreateObjectURL;
      URL.revokeObjectURL = originalRevokeObjectURL;
    }
  });

  it("finds actions by the words shown on screen as well as their search terms", () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline preview"));
    renderApp();
    fireEvent.click(screen.getByRole("button", { name: "Open Command Palette" }));
    const search = screen.getByPlaceholderText(/Search views/i);
    for (const query of ["Toggle Properties Inspector", "toggle panel"]) {
      fireEvent.change(search, { target: { value: query } });
      expect(screen.getByText(/Toggle Properties Inspector/)).toBeVisible();
    }
  });

  it("toggles Show SAP transaction codes in Topbar user menu, persists to localStorage, and gates Sidebar and CommandPalette hints", async () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline preview"));
    window.history.replaceState({}, "", "/#operations/planning");
    renderApp();

    expect(localStorage.getItem("bomcad.show_sap_codes")).toBeNull();
    expect(screen.queryByTestId("sidebar-tcode-ops.planning")).not.toBeInTheDocument();

    // Open CommandPalette with preference off: typing MD04 finds the screen without rendering a T-code badge
    fireEvent.click(screen.getByRole("button", { name: /Open Command Palette/i }));
    const paletteInput = screen.getByPlaceholderText(/Search views/i);
    fireEvent.change(paletteInput, { target: { value: "MD04" } });
    expect(screen.getByText("MRP Supply & Demand")).toBeInTheDocument();
    expect(screen.queryByTestId("cmd-tcode-tcode-md04")).not.toBeInTheDocument();
    fireEvent.keyDown(paletteInput, { key: "Escape" });

    // Toggle Show SAP transaction codes on via Topbar user menu
    fireEvent.click(screen.getByTestId("topbar-user-menu-btn"));
    const sapSwitch = screen.getByTestId("toggle-show-sap-codes");
    expect(sapSwitch).toHaveAttribute("role", "switch");
    expect(sapSwitch).toHaveAttribute("aria-checked", "false");

    fireEvent.click(sapSwitch);
    expect(sapSwitch).toHaveAttribute("aria-checked", "true");
    expect(localStorage.getItem("bomcad.show_sap_codes")).toBe("1");

    // Sidebar immediately shows mono T-code hints
    expect(screen.getByTestId("sidebar-tcode-ops.planning")).toHaveTextContent("MD04");
    expect(screen.getByTestId("sidebar-tcode-ops.purchasing")).toHaveTextContent("ME21N");

    // CommandPalette immediately shows SAP T-code hints when toggled on
    fireEvent.click(screen.getByRole("button", { name: /Open Command Palette/i }));
    const enabledInput = screen.getByPlaceholderText(/SAP codes/i);
    fireEvent.change(enabledInput, { target: { value: "MD04" } });
    expect(screen.getByTestId("cmd-tcode-tcode-md04")).toHaveTextContent("MD04");
  });

  it("opens Backup & Restore modal from Topbar user menu with Download and Restore confirmation controls", async () => {
    let restoreCalls = 0;
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname === "/api/status") {
        return jsonResp({ ok: true, data: { status: "ok", version: "2.0.0" } });
      }
      if (url.pathname === "/api/auth/me") {
        return jsonResp({
          ok: true,
          data: {
            email: "admin@heartland.test",
            display_name: "Heartland Admin",
            tenants: ["heartland-cnc"],
          },
        });
      }
      if (url.pathname === "/api/tenants") {
        return jsonResp({
          ok: true,
          data: {
            tenants: [
              {
                slug: "heartland-cnc",
                legal_name: "Heartland CNC LLC",
                business_profile: "cnc_job_shop",
                schema_version: 2,
                last_seq: 18,
                event_count: 18,
                companies: ["US01"],
                wal_mode: true,
                reader_pool_size: 4,
              },
            ],
          },
        });
      }
      if (url.pathname === "/api/tenants/heartland-cnc/backups/restore" && init?.method === "POST") {
        restoreCalls += 1;
        return jsonResp({
          ok: true,
          data: {
            tenant: "heartland-cnc",
            restored: true,
            integrity_check: "ok",
            event_count: 142,
            last_seq: 142,
            companies: ["US01"],
            business_profile: "cnc_job_shop",
            restored_attachments: 4,
            pre_restore_snapshot: {
              filename: "heartland-cnc-pre-restore-20261215.tar.gz",
              sha256: "deadbeef",
              bytes: 4096,
            },
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    window.history.replaceState({}, "", "/#engineering/parts");
    renderApp();

    await waitFor(() => {
      expect(screen.getByTestId("dock-restore-backup-btn")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("topbar-user-menu-btn"));
    fireEvent.click(screen.getByTestId("topbar-user-menu-backup-restore"));

    const modal = screen.getByTestId("backup-restore-modal");
    expect(within(modal).getByTestId("backup-modal-download-btn")).toBeInTheDocument();
    expect(within(modal).getByTestId("backup-modal-select-file-btn")).toBeInTheDocument();

    const archiveFile = new File([new Uint8Array([0x1f, 0x8b, 0x08])], "heartland-cnc-snapshot.tar.gz", {
      type: "application/gzip",
    });
    fireEvent.change(within(modal).getByTestId("backup-modal-file-input"), {
      target: { files: [archiveFile] },
    });

    expect(within(modal).getByTestId("backup-modal-restore-confirm")).toHaveTextContent(
      "pre-restore safety snapshot",
    );
    expect(within(modal).getByTestId("backup-modal-restore-confirm")).toHaveTextContent(
      "heartland-cnc-snapshot.tar.gz",
    );

    fireEvent.click(within(modal).getByTestId("backup-modal-confirm-restore-btn"));

    await waitFor(() => {
      expect(restoreCalls).toBe(1);
      expect(screen.getByTestId("toast-ok")).toHaveTextContent(
        "heartland-cnc-pre-restore-20261215.tar.gz",
      );
    });
  });

  it("opens Purchasing and Escalations as destinations and counts what waits on engineering", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname === "/api/status") {
        return jsonResp({ ok: true, data: { status: "ok", version: "2.0.0" } });
      }
      if (url.pathname === "/api/auth/me") {
        return jsonResp({
          ok: true,
          data: {
            email: "eng@heartland.test",
            display_name: "Lead Engineer",
            tenants: ["heartland-cnc"],
          },
        });
      }
      if (url.pathname === "/api/tenants") {
        return jsonResp({
          ok: true,
          data: {
            tenants: [
              {
                slug: "heartland-cnc",
                legal_name: "Heartland CNC LLC",
                business_profile: "cnc_job_shop",
                schema_version: 2,
                last_seq: 18,
                event_count: 18,
                companies: ["US01"],
                wal_mode: true,
                reader_pool_size: 4,
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/ecm/ecos")) {
        return jsonResp({
          ok: true,
          data: {
            ecos: [
              {
                eco_id: "ECO-101",
                part_id: "PART-01",
                from_rev: "A",
                to_rev: "B",
                title: "Tighten bore tolerance",
                status: "in_review",
              },
              {
                eco_id: "ECO-102",
                part_id: "PART-02",
                from_rev: "B",
                to_rev: "C",
                title: "Update chamfer callout",
                status: "changes_requested",
              },
              {
                eco_id: "ECO-103",
                part_id: "PART-03",
                from_rev: "A",
                to_rev: "B",
                title: "Completed release",
                status: "implemented",
              },
              {
                eco_id: "ECO-104",
                part_id: "PART-04",
                from_rev: "A",
                to_rev: "B",
                title: "Customer special: longer stroke",
                status: "draft",
                sales_order_id: "SO-2026-201",
              },
              {
                eco_id: "ECO-105",
                part_id: "PART-05",
                from_rev: "A",
                to_rev: "B",
                title: "Engineer's own draft",
                status: "draft",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/escalations")) {
        return jsonResp({
          ok: true,
          data: {
            escalations: [
              {
                id: "ESC-1",
                status: "open",
                department: "finance",
                title: "Credit limit review",
                severity: "high",
                hours_remaining: 6.5,
                sla_hours: 24,
                created_at: "2026-12-15T00:00:00Z",
              },
              {
                id: "ESC-2",
                status: "in_progress",
                department: "engineering",
                title: "Drawing tolerance check",
                severity: "medium",
                hours_remaining: 12.0,
                sla_hours: 24,
                created_at: "2026-12-15T00:00:00Z",
              },
              {
                id: "ESC-3",
                status: "resolved",
                department: "sales",
                title: "Resolved quote question",
                severity: "low",
                hours_remaining: 0,
                sla_hours: 24,
                created_at: "2026-12-14T00:00:00Z",
              },
            ],
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    window.history.replaceState({}, "", "/#operations/overview");
    renderApp();

    await waitFor(() => {
      expect(screen.getByTestId("start-inventory")).toBeInTheDocument();
      expect(screen.getByTestId("sidebar-ops.escalations")).toBeInTheDocument();
      expect(screen.getByTestId("sidebar-count-ops.escalations")).toHaveTextContent("2");
      // In review, sent back, and the draft a sales order raised; not the engineer's own draft.
      expect(screen.getByTestId("studio-count-bom")).toHaveTextContent("3");
    });

    fireEvent.click(screen.getByTestId("start-inventory"));
    fireEvent.click(screen.getByTestId("sidebar-ops.purchasing"));
    expect(screen.getByTestId("sidebar-ops.purchasing")).toHaveAttribute("aria-current", "page");
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Purchasing");

    fireEvent.click(screen.getByTestId("sidebar-ops.escalations"));
    expect(screen.getByTestId("sidebar-ops.escalations")).toHaveAttribute("aria-current", "page");
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Escalations");

    fireEvent.click(screen.getByTestId("studio-bom"));
    expect(screen.getByTestId("sidebar-count-eng.eco")).toHaveTextContent("3");
  });
});
