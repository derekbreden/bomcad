import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { todayIsoDate } from "../../lib/format";
import { jsonResp, renderLive, type CapturedRequest } from "../../test/liveView";
import { BooksOverviewView } from "./BooksOverviewView";

describe("Books overview", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    sessionStorage.clear();
  });

  it("opens the two-step QuickBooks import from Setup & import", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/overview")) {
        return jsonResp({
          ok: true,
          data: {
            books: {
              checking_balance: "12500.00",
              ar_open_total: "0.00",
              ap_open_total: "0.00",
              credit_card_balance: "0.00",
              ytd_net_income: "4200.00",
              open_invoices_count: 0,
              open_bills_count: 0,
            },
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

    renderLive("callahan-farm", "ag_farm", <BooksOverviewView offlineQueuedCount={0} />);

    // A farm's import opens on PcMars; this one switches to QuickBooks
    fireEvent.click(await screen.findByTestId("books-overview-more-btn"));
    fireEvent.click(screen.getByTestId("books-overview-qb-import-btn"));
    const modal = await screen.findByTestId("books-qb-import-modal");
    fireEvent.click(within(modal).getByTestId("books-import-tab-qb"));
    const fileInput = within(modal).getByTestId("books-qb-file-input") as HTMLInputElement;
    const qbCsv = "Date,Account,Debit,Credit\n2026-01-01,1100,1000.00,0.00\n2026-01-01,3000,0.00,1000.00\n";
    const qbFile = new File([qbCsv], "Callahan_QB.csv", { type: "text/csv" });
    Object.defineProperty(qbFile, "text", { value: async () => qbCsv });
    fireEvent.change(fileInput, { target: { files: [qbFile] } });

    await waitFor(() => {
      expect(screen.getByTestId("books-qb-dry-run-summary")).toHaveTextContent("Ready to import");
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

  it("leads with checking as of the local date, then recent lines and what needs attention; tax info carries entity type and fiscal year", async () => {
    const requests: CapturedRequest[] = [];
    const expectedLocalToday = todayIsoDate();

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method: init?.method ?? "GET", path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/overview")) {
        const requestedAsOf = new URLSearchParams(url.search).get("as_of") || expectedLocalToday;
        return jsonResp({
          ok: true,
          data: {
            as_of: requestedAsOf,
            books: {
              checking_balance: "48200.00",
              ar_open_total: "0.00",
              ap_open_total: "0.00",
              credit_card_balance: "0.00",
              ytd_net_income: "12500.00",
            },
          },
        });
      }
      if (url.pathname.endsWith("/finance/statements")) {
        return jsonResp({
          ok: true,
          data: {
            income_statement: { total_revenue: "20000.00", total_opex: "7500.00", net_income: "12500.00" },
            balance_sheet: { assets: { "1100": "48200.00" }, liabilities: {} },
          },
        });
      }
      if (url.pathname.endsWith("/finance/journal")) {
        return jsonResp({
          ok: true,
          data: {
            entries: [
              {
                id: "JE-CHK-1418",
                date: "2026-12-07",
                description: "Payment to Heartland Ag Co-op — Bill BILL-CRO-2000",
                reference: "CHK-1418",
                is_reversed: false,
                total_debit: "3450.00",
                total_credit: "3450.00",
                account_delta: "-3450.00",
                running_balance: "48200.00",
                lines: [
                  { account: "2100", account_name: "Accounts Payable", debit: "3450.00", credit: "0", memo: "" },
                  { account: "1100", account_name: "Farm Checking", debit: "0", credit: "3450.00", memo: "" },
                ],
              },
            ],
            total: 1,
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.bills.list")) {
        return jsonResp({
          ok: true,
          data: {
            bills: [
              { vendor_name: "Lakeshore Bulk Fuel & Oil", due_date: "2020-01-10", open_amount: "1190.00", status: "open" },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.company.branding")) {
        return jsonResp({ ok: true, data: { legal_name: "Callahan Farms LLC", tax_id: "47-1234567" } });
      }
      if (url.pathname.endsWith("/books/op/books.company.branding.set")) {
        return jsonResp({ ok: true, data: parsedBody });
      }
      if (url.pathname.endsWith("/master/companies") && (init?.method ?? "GET") === "GET") {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "US01",
                version: 2,
                archived: false,
                data: {
                  company_code: "US01",
                  legal_name: "Callahan Farms LLC",
                  business_profile: "ag_farm",
                  base_currency: "USD",
                  fiscal_year_start_month: 1,
                },
              },
            ],
            total: 1,
          },
        });
      }
      if (url.pathname.endsWith("/master/companies/US01") && init?.method === "PUT") {
        return jsonResp({ ok: true, data: { id: "US01", version: 3, data: parsedBody } });
      }
      return jsonResp({ ok: true, data: [] });
    });

    renderLive("callahan-farm", "ag_farm", <BooksOverviewView offlineQueuedCount={0} />);

    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/overview"))).toBe(true);
    });
    const overviewReq = requests.find((r) => r.path.endsWith("/overview"))!;
    expect(new URLSearchParams(overviewReq.search).get("as_of")).toBe(expectedLocalToday);

    expect(await screen.findByTestId("books-checking-balance")).toHaveTextContent("$48,200.00");
    expect(screen.getByTestId("books-checking")).toHaveTextContent("Farm Checking");
    const recent = await screen.findByTestId("books-recent-activity");
    expect(recent).toHaveTextContent("Heartland Ag Co-op");
    expect(recent).toHaveTextContent("\u2212$3,450.00");
    expect(screen.getByTestId("books-attention-bills")).toHaveTextContent("1 bill to pay");
    expect(screen.getByTestId("books-attention-bills")).toHaveTextContent("Past due");
    expect(screen.getByTestId("books-net-income")).toHaveTextContent("$12,500.00");

    fireEvent.click(screen.getByTestId("books-overview-more-btn"));
    fireEvent.click(await screen.findByTestId("books-overview-tax-info-btn"));
    const taxModal = await screen.findByTestId("company-tax-info-modal");

    const entitySelect = within(taxModal).getByTestId("company-tax-entity-type") as HTMLSelectElement;
    const fiscalSelect = within(taxModal).getByTestId("company-tax-fiscal-year") as HTMLSelectElement;
    fireEvent.change(entitySelect, { target: { value: "llc" } });
    fireEvent.change(fiscalSelect, { target: { value: "7" } });
    fireEvent.click(within(taxModal).getByTestId("company-tax-info-save-btn"));

    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.company.branding.set"))).toBe(true);
      expect(requests.some((r) => r.path.endsWith("/master/companies/US01") && r.method === "PUT")).toBe(true);
    });
    const companyPut = requests.find((r) => r.path.endsWith("/master/companies/US01") && r.method === "PUT")!;
    expect(companyPut.body).toMatchObject({
      expected_version: 2,
      data: expect.objectContaining({ fiscal_year_start_month: 7 }),
    });
  });

  it("keeps setup in a Setup & import menu, in a farm's words", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/overview")) {
        return jsonResp({
          ok: true,
          data: {
            books: { checking_balance: "14500.00", ar_open_total: "2200.00" },
          },
        });
      }
      if (url.pathname.endsWith("/finance/statements")) {
        return jsonResp({
          ok: true,
          data: {
            balance_sheet: { assets: { "1100": "14500.00" }, liabilities: {} },
            income_statement: { total_revenue: "48000.00", total_opex: "12000.00", net_income: "36000.00" },
          },
        });
      }
      return jsonResp({ ok: true, data: [] });
    });

    const overviewView = renderLive(
      "callahan-farm",
      "ag_farm",
      <BooksOverviewView offlineQueuedCount={0} />,
    );
    const setupBtn = await screen.findByTestId("books-overview-more-btn");
    expect(setupBtn).toHaveTextContent("Setup & import");
    fireEvent.click(setupBtn);
    expect(screen.getByTestId("books-overview-tax-info-btn")).toHaveTextContent("Farm tax info");
    expect(screen.getByTestId("books-overview-opening-bal-btn")).toHaveTextContent("Opening balances");
    expect(screen.getByTestId("books-overview-qb-import-btn")).toHaveTextContent(
      "Import PcMars or QuickBooks",
    );
    overviewView.unmount();
  });

  it("a farm with no records sees its setup steps and no zero totals", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/finance/statements")) {
        return jsonResp({
          income_statement: { total_revenue: "0.00", total_opex: "0.00", net_income: "0.00" },
          balance_sheet: { assets: { "1100": "0.00" }, liabilities: {} },
        });
      }
      if (url.pathname.endsWith("/overview")) {
        return jsonResp({
          books: { checking_balance: "0.00", ar_open_total: "0.00", ap_open_total: "0.00", credit_card_balance: "0.00", ytd_net_income: "0.00", open_invoices_count: 0, open_bills_count: 0 },
        });
      }
      return jsonResp({ ok: true, data: [] });
    });
    const ovView = renderLive("callahan-farm", "ag_farm", <BooksOverviewView offlineQueuedCount={0} />);
    expect(ovView.container.querySelector(".view-subtitle")).toBeNull();
    const emptyCard = await screen.findByTestId("books-overview-empty");
    expect(emptyCard).toHaveTextContent(/Set up your books/i);
    expect(emptyCard).toHaveTextContent(/Add farm tax details/i);
    expect(emptyCard).toHaveTextContent(/Enter opening balances/i);
    expect(emptyCard).toHaveTextContent(/Import PcMars or QuickBooks/i);
    expect(emptyCard).toHaveTextContent(/Write your first check or deposit/i);
    expect(emptyCard).toHaveTextContent(/Open checkbook/i);
    expect(emptyCard).not.toHaveTextContent(/Create First Invoice/i);
    expect(ovView.container.querySelectorAll(".btn-primary")).toHaveLength(1);
    expect(ovView.container.textContent).not.toContain("$0.00");
    ovView.unmount();
  });
});
