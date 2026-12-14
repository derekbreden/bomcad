import React, { useEffect, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { AppStateProvider, useAppState } from "../../state/AppStateContext";
import { ToastStack } from "../../components/ToastStack";
import { BankingReconView } from "./BankingReconView";
import { BooksOverviewView } from "./BooksOverviewView";
import { MoneyOutView } from "./MoneyOutView";
import { MoneyInView } from "./MoneyInView";
import { AssetsLoansTaxView } from "./AssetsLoansTaxView";
import { ReportsCpaView } from "./ReportsCpaView";
import { AgDomainQuickPanel, CustomerDepositModal } from "./components/InvoiceModals";
import { DisposeAssetModal } from "./components/AssetLoanFuelModals";
import { QuickBooksImportModal } from "./components/QuickBooksImportModal";
import { ReceiptInboxPanel } from "./components/ReceiptInboxPanel";
import type { OfflineSyncState } from "../../offline/useOfflineSync";
import type { BusinessProfile, TenantSummary } from "../../types/domain";

interface CapturedRequest {
  method: string;
  path: string;
  search: string;
  body: unknown;
}

function jsonResp(data: unknown, status = 200) {
  return new Response(JSON.stringify(data), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

function makeTenant(slug: string, profile: BusinessProfile, company = "US01"): TenantSummary {
  return {
    slug,
    legal_name: `${slug} LLC`,
    business_profile: profile,
    schema_version: 2,
    last_seq: 10,
    event_count: 10,
    companies: [company],
    wal_mode: true,
    reader_pool_size: 4,
  };
}

function LiveBoot({
  tenant,
  tenants,
  children,
}: {
  tenant: string;
  tenants: TenantSummary[];
  children: React.ReactNode;
}) {
  const { setTenants, setActiveTenant, setIsLiveServerConnected, setAuthUser } = useAppState();
  const [ready, setReady] = useState(false);

  useEffect(() => {
    setTenants(tenants);
    setActiveTenant(tenant);
    setIsLiveServerConnected(true);
    setAuthUser({ email: "controller@bomcad.test", display_name: "Controller" });
    setReady(true);
  }, [tenant, tenants, setTenants, setActiveTenant, setIsLiveServerConnected, setAuthUser]);

  if (!ready) return null;
  return (
    <>
      {children}
      <ToastStack />
    </>
  );
}

function renderLiveView(
  tenant: string,
  profile: BusinessProfile,
  node: React.ReactNode,
  company = "US01",
) {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  const tenants = [makeTenant(tenant, profile, company)];
  return render(
    <QueryClientProvider client={qc}>
      <AppStateProvider>
        <LiveBoot tenant={tenant} tenants={tenants}>
          {node}
        </LiveBoot>
      </AppStateProvider>
    </QueryClientProvider>,
  );
}

function makeMockOfflineSync(): OfflineSyncState {
  return {
    isOnline: true,
    isFlushing: false,
    queued: [],
    lastFlush: null,
    refreshQueue: vi.fn(async () => {}),
    recordServiceVisit: vi.fn(async () => ({ mode: "online" as const, id: "VIS-LIVE-1" })),
    flushNow: vi.fn(async () => ({ flushed: 0, failed: 0, remaining: 0, errors: [] })),
    discardQueued: vi.fn(async () => {}),
  };
}

describe("Books Area Live HTTP Wire-Contract Suite", () => {
  const origCreateObjectUrl = URL.createObjectURL;
  const origRevokeObjectUrl = URL.revokeObjectURL;

  beforeEach(() => {
    URL.createObjectURL = vi.fn(() => "blob:mock-download");
    URL.revokeObjectURL = vi.fn();
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
  });

  afterEach(() => {
    vi.restoreAllMocks();
    localStorage.clear();
    URL.createObjectURL = origCreateObjectUrl;
    URL.revokeObjectURL = origRevokeObjectUrl;
  });

  it("BankingReconView switches accounts (2050/2310), imports with format+raw_content+source_label (NOT content_base64), and sends line_id on match/unmatch", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/books/op/books.accounts.list")) {
        return jsonResp({
          ok: true,
          data: {
            accounts: [
              { code: "1100", name: "Operating Checking", role: "bank", account_type: "Asset", active: true },
              { code: "2050", name: "Chase Business Card", role: "credit_card", account_type: "Liability", active: true },
              { code: "2310", name: "Operating LOC", role: "operating_loc", account_type: "Liability", active: true },
              { code: "6320", name: "Shop Supplies", role: "expense", account_type: "Expense", active: true },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.statements.list")) {
        const acct = (parsedBody as Record<string, unknown> | undefined)?.account_code ?? "1100";
        return jsonResp({
          ok: true,
          data: {
            lines: [
              {
                line_id: `STMT-${acct}-UNM`,
                date: "2026-06-10",
                account_code: acct,
                description: `McMaster Supply (${acct})`,
                amount: "-245.50",
                status: "unmatched",
                suggested_matches: [
                  {
                    journal_entry_id: "JE-501",
                    posting_date: "2026-06-10",
                    reference: "AP-501",
                    memo: "McMaster Hardware",
                    signed_account_impact: "-245.50",
                    confidence: "high",
                    reason: "Exact amount & date",
                  },
                ],
              },
              {
                line_id: `STMT-${acct}-MAT`,
                date: "2026-06-08",
                account_code: acct,
                description: "Matched Wire Deposit",
                amount: "1500.00",
                status: "matched",
                matched_journal_id: "JE-490",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.statements.import")) {
        return jsonResp({ ok: true, data: { imported_count: 2 } });
      }
      if (url.pathname.endsWith("/books/op/books.statements.match")) {
        return jsonResp({ ok: true, data: { matched: true } });
      }
      if (url.pathname.endsWith("/books/op/books.statements.unmatch")) {
        return jsonResp({ ok: true, data: { unmatched: true } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    const { container } = renderLiveView("callahan-farm", "ag_farm", <BankingReconView />);

    // Default Screen 1 is Checkbook Register; switch to Bank Feed & Recon tab to test statement matching
    expect(screen.getByTestId("tab-checkbook-register")).toHaveAttribute("aria-selected", "true");
    fireEvent.click(screen.getByTestId("tab-bank-feed-recon"));

    await waitFor(() => {
      expect(screen.getByText("McMaster Supply (1100)")).toBeInTheDocument();
    });

    // Switch account selector to 2050 Credit Card and verify live statements.list payload
    const acctSelect = screen.getByTestId("banking-account-select");
    fireEvent.change(acctSelect, { target: { value: "2050" } });
    await waitFor(() => {
      expect(screen.getByText("McMaster Supply (2050)")).toBeInTheDocument();
    });
    expect(
      requests.some(
        (r) =>
          r.path.endsWith("/books/op/books.statements.list") &&
          (r.body as Record<string, unknown>)?.account_code === "2050",
      ),
    ).toBe(true);

    // Upload CSV statement into 2050 -> assert exact C9 payload (format + raw_content + source_label, NO content_base64)
    const csvContent = "Date,Description,Amount\n2026-06-11,Frontier Diesel,-182.40\n";
    const fileInput = container.querySelector('input[type="file"]') as HTMLInputElement;
    expect(fileInput).not.toBeNull();
    const csvFile = new File([csvContent], "chase-2050-june.csv", { type: "text/csv" });
    Object.defineProperty(csvFile, "text", { value: async () => csvContent });
    fireEvent.change(fileInput, { target: { files: [csvFile] } });

    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.statements.import"))).toBe(true);
    });
    const importReq = requests.find((r) => r.path.endsWith("/books/op/books.statements.import"))!;
    expect(importReq.body).toEqual({
      account_code: "2050",
      format: "csv",
      raw_content: csvContent,
      source_label: "chase-2050-june.csv",
    });
    expect(importReq.body as Record<string, unknown>).not.toHaveProperty("content_base64");
    expect(importReq.body as Record<string, unknown>).not.toHaveProperty("filename");

    // Match line -> sends `line_id` (NOT `statement_line_id`)
    fireEvent.click(screen.getByRole("button", { name: /^Match Rule$/i }));
    const matchModal = await screen.findByTestId("banking-match-modal");
    fireEvent.click(within(matchModal).getByTestId("banking-match-confirm-btn"));

    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.statements.match"))).toBe(true);
    });
    const matchReq = requests.find((r) => r.path.endsWith("/books/op/books.statements.match"))!;
    expect(matchReq.body).toEqual({
      line_id: "STMT-2050-UNM",
      journal_entry_id: "JE-501",
    });
    expect(matchReq.body as Record<string, unknown>).not.toHaveProperty("statement_line_id");

    // Unmatch line -> sends `line_id` (NOT `statement_line_id`)
    fireEvent.click(screen.getByRole("button", { name: /^Unmatch$/i }));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.statements.unmatch"))).toBe(true);
    });
    const unmatchReq = requests.find((r) => r.path.endsWith("/books/op/books.statements.unmatch"))!;
    expect(unmatchReq.body).toEqual({ line_id: "STMT-2050-MAT" });
    expect(unmatchReq.body as Record<string, unknown>).not.toHaveProperty("statement_line_id");

    // Switch account selector to 2310 Operating LOC
    fireEvent.change(acctSelect, { target: { value: "2310" } });
    await waitFor(() => {
      expect(
        requests.some(
          (r) =>
            r.path.endsWith("/books/op/books.statements.list") &&
            (r.body as Record<string, unknown>)?.account_code === "2310",
        ),
      ).toBe(true);
    });
  });

  it("MoneyOutView sends exact C1 LandedCostCharge to /procure/landed-cost and C6 payee_name + apply_to_bill_ids on Check Writer", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/books/op/books.bills.list")) {
        return jsonResp({
          ok: true,
          data: {
            bills: [
              {
                bill_id: "BILL-701",
                vendor_id: "V-FRONTIER",
                vendor_name: "Frontier Ag Co-op",
                date: "2026-06-01",
                due_date: "2026-06-30",
                amount: "1250.00",
                open_amount: "1250.00",
                status: "open",
              },
              {
                bill_id: "BILL-702",
                vendor_id: "V-FRONTIER",
                vendor_name: "Frontier Ag Co-op",
                date: "2026-06-05",
                due_date: "2026-07-05",
                amount: "750.00",
                open_amount: "750.00",
                status: "open",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.checks.next_number")) {
        return jsonResp({ ok: true, data: { next_check_number: "1099" } });
      }
      if (url.pathname.endsWith("/books/op/books.checks.write")) {
        return jsonResp({ ok: true, data: { check_id: "CHK-5001", check_number: "1099" } });
      }
      if (url.pathname.endsWith("/books/checks/CHK-5001/pdf")) {
        return new Response(new Uint8Array([0x25, 0x50, 0x44, 0x46]), {
          status: 200,
          headers: {
            "Content-Type": "application/pdf",
            "Content-Disposition": 'inline; filename="check-1099.pdf"',
          },
        });
      }
      if (url.pathname.endsWith("/procure/landed-cost")) {
        return jsonResp({ ok: true, data: { capitalized_total: "695.50" } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveView("toby-gizmo", "hardware_d2c", <MoneyOutView />);

    await waitFor(() => {
      expect(screen.getByText("BILL-701")).toBeInTheDocument();
    });

    // 1. Landed Cost C1 Contract
    fireEvent.click(screen.getByRole("button", { name: /POs & Landed Cost/i }));
    fireEvent.change(screen.getByLabelText(/^Purchase Order$/i), { target: { value: "PO-901" } });
    fireEvent.change(screen.getByLabelText(/^Goods Receipt ID$/i), { target: { value: "GR-901" } });
    fireEvent.change(screen.getByLabelText(/Freight & Brokerage/i), { target: { value: "480.00" } });
    fireEvent.change(screen.getByLabelText(/Customs Duty \/ Tariff/i), { target: { value: "215.50" } });
    fireEvent.change(screen.getByLabelText(/Duty Classification/i), { target: { value: "customs_duty" } });
    fireEvent.change(screen.getByLabelText(/Allocation Basis/i), { target: { value: "by_weight" } });
    fireEvent.change(screen.getByLabelText(/Carrier \/ Broker Vendor ID/i), { target: { value: "V-DHL" } });
    fireEvent.click(screen.getByTestId("capitalize-landed-cost-btn"));

    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/procure/landed-cost"))).toBe(true);
    });
    const lcReq = requests.find((r) => r.path.endsWith("/procure/landed-cost"))!;
    expect(lcReq.method).toBe("POST");
    const lcBody = lcReq.body as {
      po_id: string;
      gr_id: string;
      charges: Array<Record<string, unknown>>;
    };
    expect(lcBody.po_id).toBe("PO-901");
    expect(lcBody.gr_id).toBe("GR-901");
    expect(lcBody.charges).toHaveLength(2);
    expect(lcBody.charges[0]).toMatchObject({
      id: expect.stringMatching(/^LC-FRT-/),
      cost_type: "freight",
      description: expect.stringContaining("PO-901"),
      amount: { amount: "480.00", currency: "USD" },
      basis: "by_weight",
      vendor_id: "V-DHL",
    });
    expect(lcBody.charges[1]).toMatchObject({
      id: expect.stringMatching(/^LC-TAR-/),
      cost_type: "customs_duty",
      description: expect.stringContaining("PO-901"),
      amount: { amount: "215.50", currency: "USD" },
      basis: "by_weight",
      vendor_id: "V-DHL",
    });
    for (const ch of lcBody.charges) {
      expect(ch).not.toHaveProperty("kind");
      expect(ch).not.toHaveProperty("allocation_method");
      expect(ch.cost_type).not.toBe("tariff_duty");
    }

    // 2. Check Writer C6 Contract (`payee_name` + `apply_to_bill_ids`)
    fireEvent.click(screen.getByRole("button", { name: /Checks & Laser PDF/i }));
    const bill701Label = await screen.findByText("BILL-701");
    const bill702Label = screen.getByText("BILL-702");
    fireEvent.click(bill701Label.closest("label")!.querySelector("input")!);
    fireEvent.click(bill702Label.closest("label")!.querySelector("input")!);
    fireEvent.click(screen.getByTestId("write-print-check-btn"));

    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.checks.write"))).toBe(true);
    });
    const checkReq = requests.find((r) => r.path.endsWith("/books/op/books.checks.write"))!;
    expect(checkReq.body).toMatchObject({
      check_number: "1099",
      bank_account_code: "1100",
      payee_name: "Frontier Ag Co-op",
      apply_to_bill_ids: ["BILL-701", "BILL-702"],
      apply_to_bills: [
        { bill_id: "BILL-701", amount: "1250.00" },
        { bill_id: "BILL-702", amount: "750.00" },
      ],
      lines: [],
    });
    expect(checkReq.body as Record<string, unknown>).not.toHaveProperty("payee");

    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/checks/CHK-5001/pdf"))).toBe(true);
    });
  });

  it("MoneyInView Friday Batch sends batch_id, invoice_date, and filter_ids", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/books/op/books.service.routes.list")) {
        return jsonResp({
          ok: true,
          data: {
            routes: [
              {
                route_id: "RT-KS-1",
                name: "Overland Park Lawn",
                customer_id: "C-1",
                property_id: "P-1",
                cadence: "weekly",
                price: "75.00",
                taxable: true,
                assigned_crew_id: "CREW-1",
              },
              {
                route_id: "RT-MO-2",
                name: "Kansas City Lawn",
                customer_id: "C-2",
                property_id: "P-2",
                cadence: "weekly",
                price: "65.00",
                taxable: false,
                assigned_crew_id: "CREW-2",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.service.visits.list")) {
        return jsonResp({
          ok: true,
          data: {
            visits: [
              {
                visit_id: "VIS-101",
                route_id: "RT-KS-1",
                customer_id: "C-1",
                property_id: "P-1",
                visit_date: "2026-06-12",
                status: "completed",
                billed_invoice_id: null,
                add_on_lines: [],
              },
              {
                visit_id: "VIS-102",
                route_id: "RT-MO-2",
                customer_id: "C-2",
                property_id: "P-2",
                visit_date: "2026-06-12",
                status: "completed",
                billed_invoice_id: null,
                add_on_lines: [],
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.service.batch_invoice")) {
        return jsonResp({ ok: true, data: { invoiced_count: 2 } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveView("greenline-lawn", "local_service", <MoneyInView offlineSync={makeMockOfflineSync()} />);

    const batchBtn = await screen.findByTestId("friday-batch-invoice-btn");
    await waitFor(() => {
      expect(batchBtn).not.toBeDisabled();
      expect(batchBtn.textContent).toContain("2");
    });

    fireEvent.click(batchBtn);
    const confirmBtn = await screen.findByTestId("confirm-friday-batch-btn");
    fireEvent.click(confirmBtn);

    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.service.batch_invoice"))).toBe(true);
    });
    const batchReq = requests.find((r) => r.path.endsWith("/books/op/books.service.batch_invoice"))!;
    expect(batchReq.body).toMatchObject({
      batch_id: expect.stringMatching(/^BATCH-\d{8}-\d{4}$/),
      invoice_date: expect.stringMatching(/^\d{4}-\d{2}-\d{2}$/),
      filter_ids: ["VIS-101", "VIS-102"],
    });
  });

  it("AssetsLoansTaxView sends exact C2 PayrollRegisterImportV2Request and displays current_principal_balance", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/books/op/books.loans.list")) {
        return jsonResp({
          ok: true,
          data: {
            loans: [
              {
                loan_id: "LN-COMBINE-26",
                lender_name: "Farm Credit Services of America",
                liability_account: "2500",
                loan_kind: "term_loan",
                original_principal: "320000.00",
                current_principal_balance: "184250.75",
                apr_percent: "5.75",
                monthly_payment: "4120.00",
                maturity_date: "2031-03-01",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.assets.list")) {
        return jsonResp({ ok: true, data: { assets: [] } });
      }
      if (url.pathname.endsWith("/books/op/books.payroll.import")) {
        return jsonResp({ ok: true, data: { journal_entry_id: "JE-PR-943" } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveView("callahan-farm", "ag_farm", <AssetsLoansTaxView />);

    // Displays `current_principal_balance` ($184,250.75), NOT stale `original_principal` ($320,000.00)
    await waitFor(() => {
      expect(screen.getByText("LN-COMBINE-26")).toBeInTheDocument();
    });
    expect(screen.getByText("$184,250.75")).toBeInTheDocument();
    expect(screen.queryByText("$320,000.00")).not.toBeInTheDocument();

    // Submit Payroll Register Import -> assert exact C2 PayrollRegisterImportV2Request
    fireEvent.change(screen.getByLabelText(/Batch ID/i), { target: { value: "PR-2026-06A" } });
    fireEvent.change(screen.getByLabelText(/Cost Center/i), { target: { value: "AG-HARVEST" } });
    fireEvent.change(screen.getByLabelText(/Gross Wages/i), { target: { value: "10000.00" } });
    fireEvent.change(screen.getByLabelText(/Employee Withholdings/i), { target: { value: "2150.00" } });
    fireEvent.change(screen.getByLabelText(/Employer Payroll Tax/i), { target: { value: "765.00" } });
    fireEvent.click(screen.getByRole("button", { name: /Post Payroll Journal/i }));

    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.payroll.import"))).toBe(true);
    });
    const prReq = requests.find((r) => r.path.endsWith("/books/op/books.payroll.import"))!;
    expect(prReq.body).toEqual({
      batch_id: "PR-2026-06A",
      provider_name: "Gusto",
      pay_period_start: expect.stringMatching(/^\d{4}-\d{2}-\d{2}$/),
      pay_period_end: expect.stringMatching(/^\d{4}-\d{2}-\d{2}$/),
      posting_date: expect.stringMatching(/^\d{4}-\d{2}-\d{2}$/),
      bank_account: "1100",
      payroll_form: "943",
      is_agricultural_form_943: true,
      lines: [
        {
          cost_center: "AG-HARVEST",
          gross_wages: "10000.00",
          employer_taxes: "765.00",
          employee_withholdings: "2150.00",
          net_pay: "7850.00",
        },
      ],
    });
    const line0 = (prReq.body as { lines: Array<Record<string, unknown>> }).lines[0];
    expect(line0).not.toHaveProperty("employee_id");
    expect(line0).not.toHaveProperty("employee_name");
    expect(prReq.body as Record<string, unknown>).not.toHaveProperty("employer_tax_liability_account");
  });

  it("ReportsCpaView NEVER falls back to fake buildDemoStatements() on 500 or 401 errors in live mode", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/finance/statements")) {
        return jsonResp(
          { ok: false, error: { code: "INTERNAL_ERROR", message: "SQLite WAL lock timeout" } },
          500,
        );
      }
      return jsonResp({ ok: true, data: {} });
    });

    const first = renderLiveView("callahan-farm", "ag_farm", <ReportsCpaView />);
    await waitFor(() => {
      expect(screen.getByTestId("reports-error-banner")).toHaveTextContent("500 INTERNAL_ERROR");
    });
    expect(screen.queryByTestId("pnl-total-opex")).not.toBeInTheDocument();
    expect(document.body.textContent).not.toContain("$113,450.00");
    first.unmount();

    // Verify 401 Unauthorized also never falls back to fake demo statements
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/finance/statements")) {
        return jsonResp(
          { ok: false, error: { code: "UNAUTHORIZED", message: "Session token expired" } },
          401,
        );
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveView("callahan-farm", "ag_farm", <ReportsCpaView />);
    await waitFor(() => {
      expect(screen.getByTestId("reports-error-banner")).toHaveTextContent("401 UNAUTHORIZED");
    });
    expect(screen.queryByTestId("pnl-total-opex")).not.toBeInTheDocument();
    expect(document.body.textContent).not.toContain("$113,450.00");
  });

  it("ReportsCpaView honors C12 account_sections vertical sums and passes tenant profile to CPA .zip download", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      requests.push({ method: init?.method ?? "GET", path: url.pathname, search: url.search, body: undefined });

      if (url.pathname.endsWith("/finance/statements")) {
        return jsonResp({
          ok: true,
          data: {
            income_statement: {
              account_balances: {
                "4010": "100000.00",
                "5010": "30000.00",
                "5100": "2500.00",
                "5300": "18000.00",
                "6010": "12000.00",
                "6100": "-750.00",
              },
              account_sections: {
                "4010": "revenue",
                "5010": "cogs",
                "5100": "variance",
                "5300": "opex",
                "6010": "opex",
                "6100": "fx",
              },
              total_revenue: "100000.00",
              total_cogs: "30000.00",
              gross_margin: "70000.00",
              total_variances: "2500.00",
              total_opex: "30000.00",
              total_fx_gain_loss: "750.00",
              net_income: "38250.00",
            },
            balance_sheet: {
              assets: { "1100": "38250.00" },
              total_assets: "38250.00",
              liabilities: {},
              total_liabilities: "0.00",
              equity_accounts: {},
              current_period_net_income: "38250.00",
              total_equity: "38250.00",
              is_balanced: true,
            },
            trial_balance: {
              lines: [
                { account: "4010", name: "Corn & Soybean Sales", account_type: "Revenue" },
                { account: "5010", name: "Seed & Fertilizer COGS", account_type: "Expense" },
                { account: "5100", name: "Purchase Price Variance", account_type: "Expense" },
                { account: "5300", name: "Hired Farm Labor", account_type: "Expense" },
                { account: "6010", name: "Insurance & Utilities", account_type: "Expense" },
                { account: "6100", name: "FX Realized Gain", account_type: "Expense" },
              ],
            },
          },
        });
      }
      if (url.pathname.endsWith("/exports/accountant/download")) {
        return new Response(new Uint8Array([0x50, 0x4b, 0x03, 0x04]), {
          status: 200,
          headers: {
            "Content-Type": "application/zip",
            "Content-Disposition": 'attachment; filename="callahan-farm-cpa.zip"',
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveView("callahan-farm", "ag_farm", <ReportsCpaView />);

    await waitFor(() => {
      expect(screen.getByTestId("pnl-total-opex")).toHaveTextContent("$30,000.00");
    });

    const pnl = screen.getByTestId("pnl-statement");
    // C12: 5300 is placed in OpEx (2 accounts: 5300 + 6010 = $30,000.00), NOT COGS (1 account: 5010)
    expect(pnl.textContent).toContain("Cost of Goods Sold (1 accounts)");
    expect(pnl.textContent).toContain("Operating Expenses (2 accounts");
    expect(screen.getByTestId("pnl-total-variances")).toHaveTextContent("$2,500.00");
    expect(screen.getByTestId("pnl-total-fx")).toHaveTextContent("$750.00");
    expect(screen.getByTestId("pnl-net-income")).toHaveTextContent("$38,250.00");

    // CPA .zip download passes tenant profile (`profile=ag_farm`)
    fireEvent.click(screen.getByRole("button", { name: /Download CPA \.zip/i }));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/exports/accountant/download"))).toBe(true);
    });
    const zipReq = requests.find((r) => r.path.endsWith("/exports/accountant/download"))!;
    const params = new URLSearchParams(zipReq.search);
    expect(params.get("profile")).toBe("ag_farm");
  });

  it("BankingReconView Screen 1 Checkbook Register queries /finance/journal and posts Check + Transfer", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/books/op/books.accounts.list")) {
        return jsonResp({
          ok: true,
          data: [
            { code: "1100", name: "Operating Checking", role: "bank", account_type: "asset", balance: "92500.00", active: true },
            { code: "1110", name: "Farm Reserve", role: "bank", account_type: "asset", balance: "25000.00", active: true },
            { code: "6320", name: "Shop Supplies", role: "expense", account_type: "expense", balance: "1200.00", active: true },
          ],
        });
      }
      if (url.pathname.endsWith("/finance/journal")) {
        return jsonResp({
          ok: true,
          data: {
            account: "1100",
            opening_balance: "95000.00",
            closing_balance: "92500.00",
            total: 1,
            entries: [
              {
                id: "JE-CHK-1055",
                date: "2026-04-18",
                description: "Frontier Co-op — Seed Corn",
                reference: "CHK #1055",
                is_reversed: false,
                total_debit: "2500.00",
                total_credit: "2500.00",
                account_delta: "-2500.00",
                running_balance: "92500.00",
                lines: [
                  { account: "6320", account_name: "Shop Supplies", debit: "2500.00", credit: "0.00", memo: "Seed" },
                  { account: "1100", account_name: "Operating Checking", debit: "0.00", credit: "2500.00", memo: "Check 1055" },
                ],
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.checks.next_number")) {
        return jsonResp({ ok: true, data: { next_check_number: "1056" } });
      }
      if (url.pathname.endsWith("/books/op/books.checks.write")) {
        return jsonResp({ ok: true, data: { check_number: "1056" } });
      }
      if (url.pathname.endsWith("/books/op/books.transfer.record")) {
        return jsonResp({ ok: true, data: { id: "XFER-1" } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveView("callahan-farm", "ag_farm", <BankingReconView />);

    await waitFor(() => {
      expect(screen.getByTestId("checkbook-register-table")).toHaveTextContent("Frontier Co-op — Seed Corn");
    });
    expect(screen.getByTestId("checkbook-current-balance")).toHaveTextContent("$92,500.00");
    expect(screen.getByTestId("checkbook-opening-balance")).toHaveTextContent("$95,000.00");
    expect(
      requests.some(
        (r) =>
          r.path.endsWith("/finance/journal") &&
          new URLSearchParams(r.search).get("account") === "1100",
      ),
    ).toBe(true);

    // Quick Write Check modal
    fireEvent.click(screen.getByTestId("checkbook-write-check-btn"));
    const chkDrawer = await screen.findByTestId("checkbook-write-check-drawer");
    fireEvent.change(within(chkDrawer).getByLabelText(/Pay to the Order of/i), {
      target: { value: "Custer Co-op" },
    });
    fireEvent.change(within(chkDrawer).getByLabelText(/Amount/i), { target: { value: "410.00" } });
    fireEvent.click(within(chkDrawer).getByTestId("checkbook-write-check-submit"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.checks.write"))).toBe(true);
    });
    const chkReq = requests.find((r) => r.path.endsWith("/books/op/books.checks.write"))!;
    expect(chkReq.body).toMatchObject({
      bank_account_code: "1100",
      payee_name: "Custer Co-op",
      lines: [{ account_code: "6320", amount: "410.00" }],
    });

    // Quick Transfer modal
    fireEvent.click(screen.getByTestId("checkbook-transfer-btn"));
    const xferDrawer = await screen.findByTestId("checkbook-transfer-drawer");
    fireEvent.change(within(xferDrawer).getByLabelText(/Amount/i), { target: { value: "5000.00" } });
    fireEvent.click(within(xferDrawer).getByTestId("checkbook-transfer-submit"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.transfer.record"))).toBe(true);
    });
    const xferReq = requests.find((r) => r.path.endsWith("/books/op/books.transfer.record"))!;
    expect(xferReq.body).toMatchObject({
      from_account: "1100",
      to_account: "1110",
      amount: "5000.00",
    });
  });

  it("ReportsCpaView Chart of Accounts CRUD, View Register -> General Ledger, Backup (.tar.gz), and CPA & Close", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/books/op/books.accounts.list")) {
        return jsonResp({
          ok: true,
          data: [
            { code: "1100", name: "Operating Checking", role: "bank", account_type: "asset", balance: "50000.00", active: true },
            { code: "6400", name: "Fuel & Oil", role: "fuel", account_type: "expense", balance: "4140.00", active: true, tax_line_hint: "Schedule F Line 19" },
          ],
        });
      }
      if (url.pathname.endsWith("/books/op/books.accounts.create")) {
        return jsonResp({ ok: true, data: { code: "6415", name: "Crop Insurance" } });
      }
      if (url.pathname.endsWith("/books/op/books.accounts.rename")) {
        return jsonResp({ ok: true, data: { code: "6400", name: "Diesel & Fuel" } });
      }
      if (url.pathname.endsWith("/books/op/books.accounts.deactivate")) {
        return jsonResp({ ok: true, data: { code: "6400", active: false } });
      }
      if (url.pathname.endsWith("/finance/journal")) {
        return jsonResp({
          ok: true,
          data: {
            account: "6400",
            opening_balance: "0.00",
            closing_balance: "4140.00",
            total: 1,
            entries: [
              {
                id: "JE-FUEL-01",
                date: "2026-05-15",
                description: "Bulk Off-Road Diesel",
                reference: "FUEL-01",
                is_reversed: false,
                total_debit: "4140.00",
                total_credit: "4140.00",
                account_delta: "4140.00",
                running_balance: "4140.00",
                lines: [
                  { account: "6400", account_name: "Fuel & Oil", debit: "4140.00", credit: "0.00", memo: "Diesel" },
                  { account: "1100", account_name: "Operating Checking", debit: "0.00", credit: "4140.00", memo: "Diesel" },
                ],
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/backup")) {
        return new Response(new Uint8Array([0x1f, 0x8b, 0x08, 0x00]), {
          status: 200,
          headers: {
            "Content-Type": "application/gzip",
            "Content-Disposition": 'attachment; filename="callahan-farm-backup.tar.gz"',
            "x-bomcad-sha256": "abcdef0123456789abcdef0123456789",
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveView("callahan-farm", "ag_farm", <ReportsCpaView />);

    // Controller close buttons are NOT cluttering the top of P&L
    expect(screen.queryByTestId("open-manual-je-btn")).not.toBeInTheDocument();

    // 1-Click Local Backup button
    fireEvent.click(screen.getByTestId("books-download-backup-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/tenants/callahan-farm/backup"))).toBe(true);
    });

    // Switch to Chart of Accounts tab
    fireEvent.click(screen.getByTestId("tab-chart-of-accounts"));
    await waitFor(() => {
      expect(screen.getByText("Fuel & Oil")).toBeInTheDocument();
    });

    // Create Account sends lowercase snake_case account_type & role
    fireEvent.click(screen.getByTestId("coa-add-account-btn"));
    const addForm = screen.getByTestId("coa-add-account-form");
    fireEvent.change(within(addForm).getByLabelText(/Account Code/i), { target: { value: "6415" } });
    fireEvent.change(within(addForm).getByLabelText(/Account Name/i), { target: { value: "Crop Insurance" } });
    fireEvent.change(within(addForm).getByLabelText(/Schedule F Line/i), { target: { value: "Schedule F Line 20" } });
    fireEvent.click(screen.getByTestId("coa-create-submit-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.accounts.create"))).toBe(true);
    });
    const createAcctReq = requests.find((r) => r.path.endsWith("/books/op/books.accounts.create"))!;
    expect(createAcctReq.body).toEqual({
      code: "6415",
      name: "Crop Insurance",
      account_type: "expense",
      role: "expense",
      tax_line_hint: "Schedule F Line 20",
    });

    // Click View Register -> switches straight to General Ledger filtered to 6400
    fireEvent.click(screen.getByTestId("coa-view-register-6400"));
    await waitFor(() => {
      expect(screen.getByTestId("general-ledger-panel")).toHaveTextContent("Bulk Off-Road Diesel");
    });
    expect(screen.getByTestId("gl-account-select")).toHaveValue("6400");

    // Controller Close actions live cleanly inside CPA & Close subtab
    fireEvent.click(screen.getByTestId("tab-cpa-close"));
    expect(screen.getByTestId("open-manual-je-btn")).toBeInTheDocument();
    expect(screen.getByTestId("open-period-close-btn")).toBeInTheDocument();
  });

  it("BooksOverviewView triggers local backup download and inline 2-step QuickBooks import", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/backup")) {
        return new Response(new Uint8Array([0x1f, 0x8b, 0x08, 0x00]), {
          status: 200,
          headers: {
            "Content-Type": "application/gzip",
            "Content-Disposition": 'attachment; filename="callahan-farm-backup.tar.gz"',
            "x-bomcad-sha256": "1122334455667788",
          },
        });
      }
      if (url.pathname.endsWith("/migrations/quickbooks")) {
        const isCommit = Boolean((parsedBody as Record<string, unknown>)?.commit);
        return jsonResp({
          ok: true,
          data: {
            balanced: true,
            committed: isCommit,
            accounts_mapped: 14,
            customers: 5,
            vendors: 8,
            transactions: 22,
            trial_balance_debits: "120000.00",
            trial_balance_credits: "120000.00",
            trial_balance_variance: "0.00",
            warnings: [],
            errors: [],
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveView("callahan-farm", "ag_farm", <BooksOverviewView offlineQueuedCount={0} />);

    // Download Backup button
    fireEvent.click(screen.getByTestId("books-overview-backup-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/tenants/callahan-farm/backup"))).toBe(true);
    });

    // Inline 2-step QuickBooks import modal
    fireEvent.click(screen.getByTestId("books-overview-qb-import-btn"));
    const modal = await screen.findByTestId("books-qb-import-modal");
    const fileInput = within(modal).getByTestId("books-qb-file-input") as HTMLInputElement;
    const qbCsv = "Date,Account,Debit,Credit\n2026-01-01,1100,1000.00,0.00\n2026-01-01,3000,0.00,1000.00\n";
    const qbFile = new File([qbCsv], "Callahan_QB.csv", { type: "text/csv" });
    Object.defineProperty(qbFile, "text", { value: async () => qbCsv });
    fireEvent.change(fileInput, { target: { files: [qbFile] } });

    await waitFor(() => {
      expect(screen.getByTestId("books-qb-dry-run-summary")).toHaveTextContent("$0.00 Variance");
    });
    const dryRunReq = requests.find((r) => r.path.endsWith("/migrations/quickbooks"))!;
    expect((dryRunReq.body as Record<string, unknown>).commit).toBe(false);

    fireEvent.click(screen.getByTestId("books-qb-commit-btn"));
    await waitFor(() => {
      expect(requests.filter((r) => r.path.endsWith("/migrations/quickbooks"))).toHaveLength(2);
    });
    const commitReq = requests.filter((r) => r.path.endsWith("/migrations/quickbooks"))[1];
    expect((commitReq.body as Record<string, unknown>).commit).toBe(true);
  });

  it("Fixes Jerry's 3 live UI landmines: AgDomainQuickPanel 4 ops, DisposeAssetModal culled_head_count, and MoneyOutView 1099 IRIS Mode 2", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/integrations/1099/iris")) {
        return jsonResp({
          ok: true,
          data: {
            content: "TIN,NAME,AMOUNT\n",
            reportable_count: 2,
            missing_w9_vendor_ids: ["V-LANDLORD-9"],
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    // 1. AgDomainQuickPanel — all 4 exact Rust op names & fields
    const agView = renderLiveView("callahan-farm", "ag_farm", <AgDomainQuickPanel />);

    // 1a. Grain Scale Ticket -> books.ag.grain.ticket.record
    fireEvent.click(screen.getByTestId("ag-scale-ticket-btn"));
    fireEvent.click(screen.getByTestId("ag-domain-submit-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.ag.grain.ticket.record"))).toBe(true);
    });
    const ticketReq = requests.find((r) => r.path.endsWith("/books/op/books.ag.grain.ticket.record"))!;
    expect(ticketReq.body).toMatchObject({
      elevator_name: "Cargill Grain Elevator",
      commodity: "corn",
      drying_charge: "145.00",
      checkoff_assessment: "10.28",
      hauling_deduction: "0.00",
    });
    expect(ticketReq.body as Record<string, unknown>).toHaveProperty("shrink_bushels");
    expect(ticketReq.body as Record<string, unknown>).toHaveProperty("crop_year");

    // 1b. IRC §451(d) Deferred Contract -> books.ag.grain.contract.upsert
    fireEvent.click(screen.getByTestId("ag-deferred-contract-btn"));
    fireEvent.click(screen.getByTestId("ag-domain-submit-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.ag.grain.contract.upsert"))).toBe(true);
    });
    const contractReq = requests.find((r) => r.path.endsWith("/books/op/books.ag.grain.contract.upsert"))!;
    expect(contractReq.body).toMatchObject({
      buyer_name: "Cargill Grain Elevator",
      contract_kind: "deferred_payment_sec451d",
      contracted_bushels: "1050.00",
      cash_price: "4.4500",
    });
    expect(String((contractReq.body as Record<string, unknown>).deferred_payment_date)).toMatch(/-01-15$/);

    // 1c. 1099-PATR Co-op Patronage -> books.ag.patronage.record
    fireEvent.click(screen.getByTestId("ag-patronage-btn"));
    fireEvent.click(screen.getByTestId("ag-domain-submit-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.ag.patronage.record"))).toBe(true);
    });
    const patrReq = requests.find((r) => r.path.endsWith("/books/op/books.ag.patronage.record"))!;
    expect(patrReq.body).toMatchObject({
      coop_name: "Frontier Ag Co-op",
      cash_amount: "4200.00",
      qualified_retained_equity: "2800.00",
      section_199a_g_dpad: "650.00",
    });
    expect(patrReq.body as Record<string, unknown>).toHaveProperty("dividend_id");

    // 1d. USDA CCC Loan -> books.ag.ccc_loan.record
    fireEvent.click(screen.getByTestId("ag-ccc-loan-btn"));
    fireEvent.change(screen.getByLabelText(/Tax Election/i), { target: { value: "section77_income" } });
    fireEvent.click(screen.getByTestId("ag-domain-submit-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.ag.ccc_loan.record"))).toBe(true);
    });
    const cccReq = requests.find((r) => r.path.endsWith("/books/op/books.ag.ccc_loan.record"))!;
    expect(cccReq.body).toMatchObject({
      pledged_bushels: "20000.00",
      loan_rate_per_bushel: "2.2000",
      principal_amount: "44000.00",
      tax_election: "section77_income",
    });
    expect(cccReq.body as Record<string, unknown>).toHaveProperty("maturity_date");
    agView.unmount();

    // 2. DisposeAssetModal -> sends culled_head_count (NOT head_count_disposed)
    const dispView = renderLiveView(
      "callahan-farm",
      "ag_farm",
      <DisposeAssetModal
        open={true}
        onClose={() => {}}
        asset={{ id: "HERD-01", name: "Angus Cows (50 head)", costBasis: "75000.00", netBookValue: "50000.00" }}
      />,
    );
    fireEvent.change(screen.getByLabelText(/Cull Head Count/i), { target: { value: "12" } });
    fireEvent.click(screen.getByRole("button", { name: /Post Form 4797 Disposal/i }));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.assets.dispose"))).toBe(true);
    });
    const dispReq = requests.find((r) => r.path.endsWith("/books/op/books.assets.dispose"))!;
    expect((dispReq.body as Record<string, unknown>).culled_head_count).toBe(12);
    expect(dispReq.body as Record<string, unknown>).not.toHaveProperty("head_count_disposed");
    dispView.unmount();

    // 3. MoneyOutView 1099 IRIS Mode 2 -> zero hardcoded Omaha strings + missing_w9_vendor_ids toast
    renderLiveView("callahan-farm", "ag_farm", <MoneyOutView />);
    fireEvent.click(screen.getByRole("button", { name: /1099-NEC Summary/i }));
    fireEvent.click(screen.getByRole("button", { name: /IRIS CSV/i }));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/integrations/1099/iris"))).toBe(true);
    });
    const irisReq = requests.find((r) => r.path.endsWith("/integrations/1099/iris"))!;
    expect(irisReq.body).toEqual({
      company: "US01",
      format: "csv",
      tax_year: new Date().getFullYear(),
    });
    expect(JSON.stringify(irisReq.body)).not.toContain("Omaha");
    expect(JSON.stringify(irisReq.body)).not.toContain("12-3456789");
    await waitFor(() => {
      expect(document.body.textContent).toContain("V-LANDLORD-9");
    });
  });

  it("Round 2 Track 1: ag_farm Cash default, sessionStorage QB auto-open, PcMars 2-step migration, Company Tax Info & Opening Balances", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/migrations/pcmars")) {
        const isCommit = Boolean((parsedBody as Record<string, unknown>)?.commit);
        return jsonResp({
          ok: true,
          data: {
            source_format: "pcmars_csv",
            company: "US01",
            commit_requested: isCommit,
            committed: isCommit,
            rows_parsed: 24,
            rows_skipped: 0,
            accounts_mapped: 12,
            enterprises_discovered: ["Corn", "Soybeans"],
            physical_quantity_rows: 8,
            transactions: 24,
            journal_lines: 48,
            trial_balance_debits: "88000.00",
            trial_balance_credits: "88000.00",
            trial_balance_variance: "0.00",
            balanced: true,
            tied_out_to_source: true,
            accounts_persisted: isCommit ? 12 : 0,
            journals_persisted: isCommit ? 24 : 0,
            schedule_f_summary: {},
            trial_balance_lines: [],
            preview_entries: [],
            warnings: [],
            errors: [],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.company.branding")) {
        return jsonResp({ ok: true, data: { legal_name: "Callahan Farms LLC", tax_id: "" } });
      }
      if (url.pathname.endsWith("/books/op/books.company.branding.set")) {
        return jsonResp({ ok: true, data: parsedBody });
      }
      if (url.pathname.endsWith("/books/op/books.opening.record")) {
        return jsonResp({ ok: true, data: { id: "OPEN-OB-1" } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    sessionStorage.setItem("bomcad.books.openQuickBooksImport", "1");
    renderLiveView("callahan-farm", "ag_farm", <BooksOverviewView offlineQueuedCount={0} />);

    // Auto-opens QuickBooks / PcMars modal and clears sessionStorage flag
    const modal = await screen.findByTestId("books-qb-import-modal");
    expect(sessionStorage.getItem("bomcad.books.openQuickBooksImport")).toBeNull();
    // Defaults statements query to Cash basis on ag_farm
    await waitFor(() => {
      expect(
        requests.some(
          (r) =>
            r.path.endsWith("/finance/statements") &&
            new URLSearchParams(r.search).get("basis") === "cash",
        ),
      ).toBe(true);
    });
    // Removes "multi-state sales tax tracking" copy on ag_farm
    expect(document.body.textContent).not.toContain("multi-state sales tax tracking");

    // PcMars CSV tab dry-run -> commit
    fireEvent.click(within(modal).getByTestId("books-import-tab-pcmars"));
    const pcInput = within(modal).getByTestId("books-pcmars-file-input") as HTMLInputElement;
    const pcCsv = "Date,Account,Description,Amount,Enterprise\n2026-04-01,5110,Seed Corn,-5000.00,Corn\n";
    const pcFile = new File([pcCsv], "callahan-pcmars.csv", { type: "text/csv" });
    Object.defineProperty(pcFile, "text", { value: async () => pcCsv });
    fireEvent.change(pcInput, { target: { files: [pcFile] } });

    await waitFor(() => {
      expect(screen.getByTestId("books-qb-dry-run-summary")).toHaveTextContent("$0.00 Variance");
    });
    fireEvent.click(screen.getByTestId("books-qb-commit-btn"));
    await waitFor(() => {
      expect(requests.filter((r) => r.path.endsWith("/migrations/pcmars"))).toHaveLength(2);
    });
    expect((requests.filter((r) => r.path.endsWith("/migrations/pcmars"))[1].body as Record<string, unknown>).commit).toBe(true);

    // Close modal, test Company Tax Info modal
    fireEvent.click(within(modal).getByRole("button", { name: /Close/i }));
    fireEvent.click(screen.getByTestId("books-overview-tax-info-btn"));
    const taxModal = await screen.findByTestId("company-tax-info-modal");
    fireEvent.change(within(taxModal).getByLabelText(/Legal Name/i), { target: { value: "Callahan Farms LLC" } });
    fireEvent.change(within(taxModal).getByLabelText(/Federal EIN/i), { target: { value: "47-9876543" } });
    fireEvent.click(within(taxModal).getByTestId("company-tax-info-save-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.company.branding.set"))).toBe(true);
    });
    expect(requests.find((r) => r.path.endsWith("/books/op/books.company.branding.set"))?.body).toMatchObject({
      legal_name: "Callahan Farms LLC",
      tax_id: "47-9876543",
    });

    // Opening Balances modal with Balance to Equity (3000) -> books.opening.record
    fireEvent.click(screen.getByTestId("books-overview-opening-bal-btn"));
    const obModal = await screen.findByTestId("opening-balances-modal");
    const amtInputs = within(obModal).getAllByLabelText(/Amount/i);
    fireEvent.change(amtInputs[0], { target: { value: "45000.00" } });
    fireEvent.click(within(obModal).getByTestId("opening-auto-balance-btn"));
    fireEvent.click(within(obModal).getByTestId("opening-balances-submit-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.opening.record"))).toBe(true);
    });
    expect(requests.find((r) => r.path.endsWith("/books/op/books.opening.record"))?.body).toMatchObject({
      lines: [
        { account: "1100", amount: "45000.00", side: "debit" },
        { account: "3000", amount: "45000.00", side: "credit" },
      ],
    });
  });

  it("Round 2 Track 1: Checkbook humanized description, Quick-Entry, Void/Reverse, Load More, Paper Reconcile & COA tax_line_hint", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/books/op/books.accounts.list")) {
        return jsonResp({
          ok: true,
          data: [
            { code: "1100", name: "Operating Checking", role: "bank", account_type: "asset", balance: "50000.00", active: true },
            { code: "6400", name: "Fuel & Oil", role: "fuel", account_type: "expense", balance: "1200.00", active: true },
          ],
        });
      }
      if (url.pathname.endsWith("/books/op/books.checks.list")) {
        return jsonResp({
          ok: true,
          data: { checks: [{ check_id: "CHK-ID-10", journal_entry_id: "JE-CHK-10" }] },
        });
      }
      if (url.pathname.endsWith("/finance/journal")) {
        const offset = Number(url.searchParams.get("offset") ?? "0");
        return jsonResp({
          ok: true,
          data: {
            account: "1100",
            opening_balance: "55000.00",
            closing_balance: "50000.00",
            total: 2,
            entries:
              offset === 0
                ? [
                    {
                      id: "JE-CHK-10",
                      date: "2026-05-01",
                      description: "V-COOP::BILL-CRO-2000",
                      display_description: "Frontier Co-op — Spring Seed Bill",
                      reference: "CHK #1010",
                      is_reversed: false,
                      total_debit: "5000.00",
                      total_credit: "5000.00",
                      account_delta: "-5000.00",
                      running_balance: "50000.00",
                      lines: [
                        { account: "6400", account_name: "Fuel & Oil", debit: "5000.00", credit: "0.00", memo: "Fuel" },
                        { account: "1100", account_name: "Operating Checking", debit: "0.00", credit: "5000.00", memo: "Chk" },
                      ],
                    },
                  ]
                : [
                    {
                      id: "JE-DEP-09",
                      date: "2026-04-28",
                      description: "Grain Elevator Deposit",
                      reference: "DEP-09",
                      is_reversed: false,
                      total_debit: "12000.00",
                      total_credit: "12000.00",
                      account_delta: "12000.00",
                      running_balance: "55000.00",
                      lines: [
                        { account: "1100", account_name: "Operating Checking", debit: "12000.00", credit: "0.00", memo: "Grain" },
                        { account: "4100", account_name: "Crop Sales", debit: "0.00", credit: "12000.00", memo: "Grain" },
                      ],
                    },
                  ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.reconcile.paper_status")) {
        return jsonResp({
          ok: true,
          data: {
            account_code: "1100",
            account_name: "Operating Checking",
            statement_date: "2026-05-31",
            opening_cleared_balance: "55000.00",
            ending_balance: "50000.00",
            cleared_entries_total: "-5000.00",
            cleared_balance: "50000.00",
            difference: "0.00",
            books_balance: "50000.00",
            cleared_entry_ids: ["JE-CHK-10"],
            uncleared_entries: [],
            all_entries: [
              {
                journal_entry_id: "JE-CHK-10",
                date: "2026-05-01",
                reference: "CHK #1010",
                description: "Frontier Co-op — Spring Seed Bill",
                amount: "-5000.00",
                cleared: true,
              },
            ],
            is_balanced: true,
            is_completed: false,
            status: "ready",
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.reconcile.paper_toggle")) {
        return jsonResp({ ok: true, data: { cleared: false } });
      }
      if (url.pathname.endsWith("/books/op/books.reconcile.paper_complete")) {
        return jsonResp({ ok: true, data: { is_completed: true } });
      }
      if (url.pathname.endsWith("/books/op/books.checks.void")) {
        return jsonResp({ ok: true, data: { status: "voided" } });
      }
      if (url.pathname.endsWith("/books/op/books.checks.write")) {
        return jsonResp({ ok: true, data: { check_number: "1011" } });
      }
      if (url.pathname.endsWith("/books/op/books.accounts.update")) {
        return jsonResp({ ok: true, data: parsedBody });
      }
      return jsonResp({ ok: true, data: {} });
    });

    const bankView = renderLiveView("callahan-farm", "ag_farm", <BankingReconView />);
    await waitFor(() => {
      expect(screen.getByTestId("checkbook-register-table")).toHaveTextContent(
        "Frontier Co-op — Spring Seed Bill",
      );
    });
    expect(screen.getByTestId("checkbook-register-table")).not.toHaveTextContent("V-COOP::BILL-CRO-2000");

    // Load More fetches offset=1
    fireEvent.click(screen.getByTestId("checkbook-load-more-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("checkbook-register-table")).toHaveTextContent("Grain Elevator Deposit");
    });

    // Inline Void calls books.checks.void for check entry
    fireEvent.click(screen.getByTestId("checkbook-void-btn-JE-CHK-10"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.checks.void"))).toBe(true);
    });

    // Keyboard Quick-Entry Row posts check on Enter
    fireEvent.change(screen.getByTestId("quick-entry-payee"), { target: { value: "County Tire" } });
    fireEvent.change(screen.getByTestId("quick-entry-payment"), { target: { value: "275.00" } });
    fireEvent.click(screen.getByTestId("quick-entry-submit-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.checks.write"))).toBe(true);
    });

    // Paper Statement Reconcile tab
    fireEvent.click(screen.getByTestId("tab-paper-reconcile"));
    await waitFor(() => {
      expect(screen.getByTestId("paper-recon-difference")).toHaveTextContent("$0.00");
    });
    fireEvent.click(screen.getByTestId("paper-recon-toggle-JE-CHK-10"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.reconcile.paper_toggle"))).toBe(true);
    });
    fireEvent.click(screen.getByTestId("paper-reconcile-complete-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.reconcile.paper_complete"))).toBe(true);
    });
    bankView.unmount();

    // ReportsCpaView: ag_farm Cash default, extendedZip=true, COA inline tax_line_hint -> updateBooksAccount
    renderLiveView("callahan-farm", "ag_farm", <ReportsCpaView />);
    fireEvent.click(screen.getByTestId("tab-chart-of-accounts"));
    const taxSelect = await screen.findByTestId("coa-tax-line-select-6400");
    fireEvent.change(taxSelect, { target: { value: "Schedule F Line 19" } });
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.accounts.update"))).toBe(true);
    });
    expect(requests.find((r) => r.path.endsWith("/books/op/books.accounts.update"))?.body).toEqual({
      code: "6400",
      tax_line_hint: "Schedule F Line 19",
    });
  });

  it("Round 2 Track 1: Deposit 422 fix, Estimate -> Sales Order, ag_farm de-clutter, Herd/Loan history, Physical Enterprise P&L & Receipt Preview", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/books/op/books.estimates.list")) {
        return jsonResp({
          ok: true,
          data: {
            estimates: [
              {
                estimate_id: "EST-99",
                date: "2026-05-01",
                valid_until: "2026-06-01",
                customer_id: "CUST-1",
                customer_name: "Cargill Grain",
                total: "4500.00",
                estimated_tax: "0.00",
                status: "open",
                lines: [{ part_id: "CORN-NO2", description: "No. 2 Corn", quantity: "1000", unit_price: "4.50" }],
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.assets.list")) {
        return jsonResp({
          ok: true,
          data: {
            assets: [
              {
                asset_id: "HERD-ANGUS",
                name: "Black Angus Cow Herd",
                in_service_date: "2023-03-01",
                method: "macrs_5yr",
                cost_basis: "120000.00",
                accumulated_depreciation: "36000.00",
                net_book_value: "84000.00",
                head_count: 85,
                remaining_head_count: 71,
                status: "active",
                partial_disposals: [
                  {
                    disposal_id: "DISP-CULL-1",
                    disposal_date: "2026-02-15",
                    culled_head_count: 14,
                    sale_proceeds: "19600.00",
                    total_gain_loss: "4200.00",
                    is_long_term_1231: true,
                  },
                ],
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.loans.list")) {
        return jsonResp({
          ok: true,
          data: {
            loans: [
              {
                loan_id: "LOC-2026",
                lender_name: "Heartland Ag Bank",
                liability_account: "2310",
                loan_kind: "line_of_credit",
                current_principal_balance: "35000.00",
                apr_percent: "7.25",
                maturity_date: "2027-03-01",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.loans.payments")) {
        return jsonResp({
          ok: true,
          data: [
            {
              payment_id: "PMT-1",
              loan_id: "LOC-2026",
              date: "2026-04-15",
              total_payment: "5250.00",
              principal_amount: "5000.00",
              interest_amount: "250.00",
              remaining_principal_balance: "35000.00",
              memo: "Spring paydown",
            },
          ],
        });
      }
      if (url.pathname.endsWith("/books/op/books.loans.draws")) {
        return jsonResp({
          ok: true,
          data: [
            {
              draw_id: "DRW-1",
              loan_id: "LOC-2026",
              date: "2026-03-10",
              amount: "40000.00",
              resulting_principal_balance: "40000.00",
              memo: "Seed & fertilizer draw",
            },
          ],
        });
      }
      if (url.pathname.endsWith("/finance/dimension-pnl")) {
        return jsonResp({
          ok: true,
          data: {
            columns: [
              {
                dimension_value: "corn-2026",
                total_revenue: "44500.00",
                total_cogs: "18000.00",
                gross_margin: "26500.00",
                total_operating_expenses: "4000.00",
                net_income: "22500.00",
                physical_qty: "10000",
                physical_unit: "bu",
                avg_price_per_unit: "4.45",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.receipts.list")) {
        return jsonResp({
          ok: true,
          data: [
            {
              receipt_id: "RCP-101",
              attachment_id: "ATT-101",
              sha256: "abcdef1234567890",
              filename: "tractor-parts.png",
              mime_type: "image/png",
              status: "needs_review",
              extracted: { suggested_category: "6320" },
            },
          ],
        });
      }
      if (url.pathname.endsWith("/books/op/books.attachments.read")) {
        return jsonResp({
          ok: true,
          data: { meta: { mime_type: "image/png" }, content_base64: "iVBORw0KGgo=" },
        });
      }
      if (url.pathname.endsWith("/books/op/books.company.branding")) {
        return jsonResp({ ok: true, data: { legal_name: "Callahan Farms LLC", tax_id: "" } });
      }
      if (url.pathname.endsWith("/books/op/books.ag.crop_share.list")) {
        return jsonResp({
          ok: true,
          data: [
            {
              lease_id: "CSL-1",
              landlord_id: "LL-1",
              landlord_name: "Olson Trust",
              field_tract: "West Quarter",
              acres: "160",
              operator_share_pct: "50",
              landlord_share_pct: "50",
              share_input_expenses: true,
              start_date: "2026-03-01",
              form_1099_misc_exempt: true,
              tax_reporting_form: "Form 4835",
              notes: "",
            },
          ],
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    // 1. CustomerDepositModal sends deferred_revenue_account + description on record, recognition_id + apply_to_invoice_id on recognize
    const depView = renderLiveView(
      "callahan-farm",
      "ag_farm",
      <CustomerDepositModal open={true} onClose={() => {}} />,
    );
    fireEvent.change(screen.getByLabelText(/Customer Name/i), { target: { value: "Cargill" } });
    fireEvent.click(screen.getByRole("button", { name: /Record Deposit \(Cr 2400\)/i }));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.deposits.record"))).toBe(true);
    });
    expect(requests.find((r) => r.path.endsWith("/books/op/books.deposits.record"))?.body).toMatchObject({
      deferred_revenue_account: "2400",
      description: expect.any(String),
    });
    depView.unmount();

    // 2. QuickBooksImportModal multi-file upload uses format: "auto"
    const qbView = renderLiveView(
      "callahan-farm",
      "ag_farm",
      <QuickBooksImportModal open={true} onClose={() => {}} />,
    );
    const qbInput = screen.getByTestId("books-qb-file-input") as HTMLInputElement;
    const f1 = new File(["a,b\n1,2"], "coa.csv", { type: "text/csv" });
    const f2 = new File(["!TRNS"], "tx.iif", { type: "text/plain" });
    Object.defineProperty(f1, "text", { value: async () => "a,b\n1,2" });
    Object.defineProperty(f2, "text", { value: async () => "!TRNS" });
    fireEvent.change(qbInput, { target: { files: [f1, f2] } });
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/migrations/quickbooks"))).toBe(true);
    });
    expect((requests.find((r) => r.path.endsWith("/migrations/quickbooks"))?.body as Record<string, unknown>).format).toBe("auto");
    qbView.unmount();

    // 3. MoneyInView: Estimate -> Sales Order + Farm Registers Crop-Share 1099-MISC exempt badge
    const miView = renderLiveView(
      "callahan-farm",
      "ag_farm",
      <MoneyInView offlineSync={makeMockOfflineSync()} />,
    );
    const convertSoBtn = await screen.findByTestId("convert-est-so-EST-99");
    fireEvent.click(convertSoBtn);
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/master/sales-orders") && r.method === "POST")).toBe(true);
    });
    fireEvent.click(screen.getByTestId("tab-farm-registers"));
    fireEvent.click(screen.getByTestId("farm-tab-crop-share"));
    await waitFor(() => {
      expect(screen.getByTestId("crop-share-exempt-badge-CSL-1")).toHaveTextContent("1099-MISC Exempt");
    });
    miView.unmount();

    // 4. MoneyOutView on ag_farm hides POs & Landed Cost and warns when payer EIN is missing on 1099 tab
    const moView = renderLiveView("callahan-farm", "ag_farm", <MoneyOutView />);
    expect(screen.queryByTestId("tab-pos-landed-cost")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /1099-NEC Summary/i }));
    await waitFor(() => {
      expect(screen.getByTestId("iris-missing-ein-warning")).toBeInTheDocument();
    });
    moView.unmount();

    // 5. AssetsLoansTaxView on ag_farm hides 50-state Nexus, displays 71 / 85 head + cull history + loan history
    const alView = renderLiveView("callahan-farm", "ag_farm", <AssetsLoansTaxView />);
    expect(screen.queryByTestId("sales-tax-nexus-card")).not.toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByTestId("asset-head-count-HERD-ANGUS")).toHaveTextContent("71 / 85 head");
    });
    fireEvent.click(screen.getByTestId("asset-cull-history-btn-HERD-ANGUS"));
    expect(screen.getByTestId("asset-cull-history-HERD-ANGUS")).toHaveTextContent("14 head");
    fireEvent.click(screen.getByTestId("loan-history-btn-LOC-2026"));
    await waitFor(() => {
      expect(screen.getByTestId("loan-history-panel-LOC-2026")).toHaveTextContent("$5,250.00");
      expect(screen.getByTestId("loan-history-panel-LOC-2026")).toHaveTextContent("Seed & fertilizer draw");
    });
    alView.unmount();

    // 6. ReportsCpaView By Enterprise displays physical_qty, physical_unit & avg_price_per_unit
    const repView = renderLiveView("callahan-farm", "ag_farm", <ReportsCpaView />);
    fireEvent.click(screen.getByRole("tab", { name: /By Enterprise/i }));
    await waitFor(() => {
      const panel = screen.getByTestId("dimension-pnl-statement");
      expect(panel).toHaveTextContent("10,000 bu");
      expect(panel).toHaveTextContent("$4.45/bu");
    });
    repView.unmount();

    // 7. ReceiptInboxPanel loads books.attachments.read side-by-side preview + Enterprise/Field label + honest OCR badge
    renderLiveView(
      "callahan-farm",
      "ag_farm",
      <ReceiptInboxPanel stagedPreviewReceipts={[]} coaAccounts={[]} />,
    );
    const approveBtn = await screen.findByTestId("approve-receipt-btn-RCP-101");
    fireEvent.click(approveBtn);
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.attachments.read"))).toBe(true);
    });
    expect(screen.getByTestId("receipt-preview-pane")).toBeInTheDocument();
    expect(screen.getByTestId("receipt-ocr-status")).toHaveTextContent("Manual entry ready (local OCR optional)");
    expect(screen.getByLabelText(/Enterprise \/ Field/i)).toBeInTheDocument();
  });
});
