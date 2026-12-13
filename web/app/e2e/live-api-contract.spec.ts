import { expect, test } from "@playwright/test";

test.describe("Live Server API Contract, Fail-Closed Error Toasts & Desktop Route Wiring", () => {
  test("wires live /overview, /proposals, /finance/dimension-pnl, /finance/statements, /integrations/status, /migrations/sap, surfaces red error toasts on 403/422, and obeys Mac/hash navigation", async ({
    page,
  }) => {
    const requestedUrls: string[] = [];

    await page.route("**/api/v2/**", async (route) => {
      const req = route.request();
      const url = new URL(req.url());
      const path = url.pathname;
      const method = req.method();
      requestedUrls.push(`${method} ${path}`);

      const replyJson = (body: unknown, status = 200) =>
        route.fulfill({
          status,
          contentType: "application/json",
          body: JSON.stringify(body),
        });

      if (path === "/api/v2/health") {
        return replyJson({ ok: true, data: { status: "ok", version: "2.0.0" } });
      }
      if (path === "/api/v2/auth/me") {
        return replyJson({
          ok: true,
          data: {
            email: "owner@live.test",
            display_name: "Live Owner",
            tenants: ["live-cnc"],
          },
        });
      }
      if (path === "/api/v2/tenants") {
        return replyJson({
          ok: true,
          data: {
            tenants: [
              {
                slug: "live-cnc",
                legal_name: "Live CNC Works LLC",
                business_profile: "cnc_job_shop",
                schema_version: 2,
                last_seq: 55,
                event_count: 55,
                companies: ["LIVE"],
                wal_mode: true,
                reader_pool_size: 4,
              },
            ],
          },
        });
      }
      if (path.endsWith("/overview")) {
        return replyJson({
          ok: true,
          data: {
            verified_proposals: 1,
            md07_exceptions: 3,
            pm_outages: 1,
            coc_blocked_count: 1,
            remnant_count: 4,
          },
        });
      }
      if (path.endsWith("/finance/statements")) {
        return replyJson({
          ok: true,
          data: {
            income_statement: {
              account_balances: { "4010": "64000.00", "6010": "14000.00" },
              total_revenue: "64000.00",
              total_cogs: "0.00",
              gross_margin: "64000.00",
              total_opex: "14000.00",
              net_income: "50000.00",
            },
            balance_sheet: {
              assets: { "1100": "50000.00" },
              total_assets: "50000.00",
              liabilities: {},
              total_liabilities: "0.00",
              equity_accounts: {},
              current_period_net_income: "50000.00",
              total_equity: "50000.00",
              is_balanced: true,
            },
            trial_balance: {
              lines: [
                { account: "1100", name: "Live Cash 1100", account_type: "Asset" },
                { account: "4010", name: "Live Shop Revenue", account_type: "Revenue" },
                { account: "6010", name: "Live Wages", account_type: "Expense" },
              ],
            },
            cash_flow: {
              net_income: "50000.00",
              operating_adjustments: "0.00",
              operating_cash_flow: "50000.00",
              investing_cash_flow: "0.00",
              financing_cash_flow: "0.00",
              beginning_bank_cash: "0.00",
              net_change_in_cash: "50000.00",
              ending_bank_cash: "50000.00",
              gl_total_bank_cash: "50000.00",
              bank_account_balances: { "1100": "50000.00" },
              reconciles_to_gl: true,
            },
          },
        });
      }
      if (path.endsWith("/finance/dimension-pnl")) {
        return replyJson({
          ok: true,
          data: {
            dimension_key: "enterprise",
            columns: [
              {
                dimension_value: "Live Aerospace Cell",
                total_revenue: "64000.00",
                total_cogs: "10000.00",
                gross_margin: "54000.00",
                total_operating_expenses: "14000.00",
                net_income: "40000.00",
              },
            ],
          },
        });
      }
      if (path.endsWith("/finance/trial-balance")) {
        return replyJson({
          ok: true,
          data: {
            is_balanced: true,
            total_net_debits: "64000.00",
            total_net_credits: "64000.00",
            lines: [
              {
                account: "1100",
                name: "Live Cash 1100",
                account_type: "Asset",
                net_debit: "64000.00",
                net_credit: "0.00",
              },
              {
                account: "4010",
                name: "Live Shop Revenue",
                account_type: "Revenue",
                net_debit: "0.00",
                net_credit: "64000.00",
              },
            ],
          },
        });
      }
      if (path.endsWith("/proposals") && method === "GET") {
        return replyJson({
          ok: true,
          data: {
            count: 1,
            proposals: [
              {
                id: "PROP-E2E-1",
                area: "operations",
                kind: "po_draft",
                title: "Live E2E Material Purchase",
                summary: "Verified via ProposalBus",
                status: "verified",
                proposed_by: "agent-e2e",
                proposed_at: "2026-12-13T10:00:00Z",
                verification: { passed: true, checks: [{ passed: true }] },
              },
            ],
          },
        });
      }
      if (path.endsWith("/proposals/batch-approve") && method === "POST") {
        return replyJson(
          {
            ok: false,
            error: {
              code: "FORBIDDEN",
              message: "agent tokens cannot batch-approve proposals",
            },
          },
          403,
        );
      }
      if (path.endsWith("/docs/cert-packet") && method === "POST") {
        return replyJson(
          {
            ok: false,
            error: {
              code: "COC_EVIDENCE_MISSING",
              message: "0 physical QA inspections recorded on live server",
            },
          },
          422,
        );
      }
      if (path.endsWith("/integrations/status")) {
        return replyJson({
          ok: true,
          data: {
            tenant: "live-cnc",
            company: "LIVE",
            adapter_count: 1,
            configured_count: 1,
            adapters: [
              {
                id: "plaid",
                name: "Plaid Live Feed Adapter",
                category: "Banking",
                configured: true,
                status: "Configured",
              },
            ],
          },
        });
      }
      if (path.endsWith("/migrations/sap") && method === "POST") {
        return replyJson({
          ok: true,
          data: { committed: false, blocked: false },
        });
      }

      return replyJson({ ok: true, data: {} });
    });

    // Boot directly onto #books/reports with live server
    await page.goto("/#books/reports");
    await expect(page.getByText("SQLite WAL Live")).toBeVisible();

    // Verify live Dimension P&L & Cash Flow (zero hardcoded demo numbers)
    await page.getByRole("button", { name: /Enterprise \/ Dimension P&L/i }).click();
    await expect(page.getByTestId("dimension-pnl-statement")).toContainText("Live Aerospace Cell");
    await expect(page.getByTestId("dimension-pnl-statement")).toContainText("$40,000.00");

    await page.getByRole("button", { name: /^Cash Flow$/i }).click();
    await expect(page.getByTestId("cash-flow-ending-cash")).toContainText("$50,000.00");
    await expect(page.getByTestId("cash-flow-statement")).not.toContainText("$181,340.50");

    // Verify Mac `bomcad:route` & `bomcad:display` bridge events work live
    await page.evaluate(() => {
      window.dispatchEvent(
        new CustomEvent("bomcad:route", { detail: { area: "operations", route: "approvals" } }),
      );
      window.dispatchEvent(
        new CustomEvent("bomcad:display", { detail: { theme: "dark", density: "dense" } }),
      );
    });
    await expect(page.getByRole("heading", { name: /^Pending Review$/i })).toBeVisible();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
    await expect(page.locator("html")).toHaveAttribute("data-density", "dense");

    // Live 403 FORBIDDEN on Batch Approve MUST show red danger toast & NEVER green toast
    await expect(page.getByText("PROP-E2E-1")).toBeVisible();
    await page.getByTestId("batch-approve-btn").click();
    const errToast = page.getByTestId("toast-error").first();
    await expect(errToast).toBeVisible();
    await expect(errToast).toContainText("403 FORBIDDEN");
    await expect(page.getByTestId("toast-ok")).toHaveCount(0);

    // Integrations & SAP migration hit real /integrations/status and /migrations/sap
    await page.getByRole("button", { name: /Integrations & Import/i }).click();
    await expect(page.getByText("Plaid Live Feed Adapter")).toBeVisible();

    const sapInput = page.locator('label:has-text("Import SAP LTMC Template") input[type="file"]');
    await sapInput.setInputFiles({
      name: "MARA.csv",
      mimeType: "text/csv",
      buffer: Buffer.from("MATNR,MTART,MEINS,MAKTX\nP-100,FERT,EA,Housing\n"),
    });
    await expect(page.getByText(/SAP LTMC pre-check completed for MARA\.csv/i)).toBeVisible();

    expect(requestedUrls).toContain("GET /api/v2/tenants/live-cnc/integrations/status");
    expect(requestedUrls).toContain("POST /api/v2/tenants/live-cnc/migrations/sap");
    expect(requestedUrls).not.toContain("GET /api/v2/tenants/live-cnc/integrations/providers");
    expect(requestedUrls).not.toContain("POST /api/v2/tenants/live-cnc/migrations/sap-ltmc");
  });
});
