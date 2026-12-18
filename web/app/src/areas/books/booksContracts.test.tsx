import React, { useEffect, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { AppStateProvider, useAppState } from "../../state/AppStateContext";
import { Sidebar } from "../../components/Sidebar";
import { PropertiesInspector } from "../../components/PropertiesInspector";
import { getUserInitials } from "../../components/Topbar";
import { ToastStack } from "../../components/ToastStack";
import { BankingReconView } from "./BankingReconView";
import { BooksOverviewView } from "./BooksOverviewView";
import { MoneyOutView } from "./MoneyOutView";
import { MoneyInView } from "./MoneyInView";
import { AssetsLoansTaxView, formatAssetMacrsLabel } from "./AssetsLoansTaxView";
import { rememberAnnualPosting } from "./reportPeriod";
import { ReportsCpaView } from "./ReportsCpaView";
import { emitNavHints } from "../../lib/navHints";
import {
  ACCOUNT_ROLE_OPTIONS,
  cleanCheckbookMemo,
  cleanCheckbookText,
  splitCheckbookPayeeAndMemo,
  formatCheckbookRef,
} from "./components/booksExportUtils";
import { ChartOfAccountsPanel } from "./components/ChartOfAccountsPanel";
import { PaperReconcilePanel } from "./components/PaperReconcilePanel";
import { CreateEstimateModal, CreateInvoiceModal, CustomerDepositModal } from "./components/InvoiceModals";
import { DisposeAssetModal, RegisterFixedAssetModal, RegisterLoanModal, RunDepreciationModal } from "./components/AssetLoanFuelModals";
import { CheckbookWriteCheckModal } from "./components/CheckbookActionModals";
import { NewVendorBillModal } from "./components/VendorBillCheckModals";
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

function farmAccounts() {
  return jsonResp({ ok: true, data: [
    { code: "1100", name: "Farm Checking", role: "bank", account_type: "asset", active: true },
    { code: "2050", name: "Farm Card", role: "credit_card", account_type: "liability", active: true },
    { code: "3000", name: "Farm Capital", role: "equity", account_type: "equity", active: true },
  ] });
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
    sessionStorage.clear();
    URL.createObjectURL = origCreateObjectUrl;
    URL.revokeObjectURL = origRevokeObjectUrl;
  });

  it("posts a bill's original and reviewed terms with the chosen account code", async () => {
    const posts: unknown[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      if (String(input).endsWith("/books/op/books.bills.record")) {
        posts.push(JSON.parse(String(init?.body)));
        if (posts.length === 1) {
          return jsonResp({ok: false, error: {message: "Try again"}}, 422);
        }
      }
      return jsonResp({ok: true, data: []});
    });
    const onClose = vi.fn();
    renderLiveView("cedar-ledger", "local_service", (
      <NewVendorBillModal open onClose={onClose} defaultPayeePlaceholder="Supplier"
        coaAccounts={[
          {code: "6320", name: "Office Supplies"},
          {code: "6340", name: "Marketing & Advertising"},
        ]}/>
    ));
    const drawer = within(await screen.findByTestId("new-vendor-bill-drawer"));
    const bytes = Uint8Array.from([137, 80, 78, 71, 13, 10, 26, 10]);
    const file = new File([bytes], "mill-creek.png", {type: "image/png"});
    file.arrayBuffer = async () => bytes.buffer;
    fireEvent.change(drawer.getByLabelText("Choose invoice file"), {target: {files: [file]}});
    expect(drawer.getByText("mill-creek.png")).toBeInTheDocument();
    expect(posts).toHaveLength(0);
    expect(drawer.getByLabelText("Due Date")).toHaveValue("");
    fireEvent.change(drawer.getByLabelText("Vendor Invoice #"), {target: {value: "MCP-2131"}});
    fireEvent.change(drawer.getByLabelText("Bill Date"), {target: {value: "2026-12-10"}});
    fireEvent.change(drawer.getByLabelText("Due Date"), {target: {value: "2026-12-31"}});
    fireEvent.change(drawer.getByLabelText("Vendor Name"), {target: {value: "Mill Creek Print & Mail"}});
    const account = drawer.getByRole("combobox", {name: "GL Account"});
    expect(account).toHaveValue("6320 — Office Supplies");
    fireEvent.focus(account);
    fireEvent.change(account, {target: {value: "advertising"}});
    expect(drawer.getByRole("option", {name: /6340.*Marketing & Advertising/})).toBeInTheDocument();
    fireEvent.keyDown(account, {key: "Enter"});
    expect(account).toHaveValue("6340 — Marketing & Advertising");
    fireEvent.change(drawer.getByLabelText("Amount ($)"), {target: {value: "114.49"}});

    const post = drawer.getByRole("button", {name: "Post Bill ($114.49)"});
    fireEvent.click(post);
    await waitFor(() => expect(posts).toHaveLength(1));
    await waitFor(() => expect(post).toBeEnabled());
    expect(drawer.getByText("mill-creek.png")).toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.click(post);
    await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
    expect(posts[1]).toEqual(posts[0]);
    expect(posts[0]).toMatchObject({
      date: "2026-12-10",
      due_date: "2026-12-31",
      printed_reference: "MCP-2131",
      lines: [{account_code: "6340", amount: "114.49"}],
      original_invoice: {filename: "mill-creek.png", content_base64: btoa(String.fromCharCode(...bytes))},
    });
  });

  it("totals priced estimate lines and keeps quantity-break pricing separate", async () => {
    const posted: unknown[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      if (String(input).endsWith("/books/op/books.estimates.create")) {
        posted.push(JSON.parse(String(init?.body)));
      }
      return jsonResp({ ok: true, data: [] });
    });
    const onClose = vi.fn();
    renderLiveView("willow-electric", "local_service", <CreateEstimateModal open onClose={onClose} />);
    const drawer = within(await screen.findByTestId("create-estimate-drawer"));
    fireEvent.click(drawer.getByRole("button", { name: "Quote quantity options" }));
    const options = within(screen.getByRole("dialog", { name: "Quote quantity options" }));
    expect(options.queryByRole("button", { name: "Add line" })).toBeNull();
    expect(options.queryByLabelText("Estimated Tax ($)")).toBeNull();
    fireEvent.click(options.getByRole("button", { name: "Cancel" }));
    const service = within(await screen.findByTestId("create-estimate-drawer"));
    fireEvent.change(service.getByLabelText("Customer"), { target: { value: "Flint Hollow Workshop" } });
    fireEvent.change(service.getByLabelText("Job"), { target: { value: "Garage installation" } });
    const labor = within(service.getByRole("group", { name: "Line 1" }));
    fireEvent.change(labor.getByLabelText("Description 1"), { target: { value: "Garage installation labor" } });
    fireEvent.change(labor.getByLabelText(/Qty/), { target: { value: "3.5" } });
    fireEvent.change(labor.getByLabelText("Unit price"), { target: { value: "95.03" } });
    fireEvent.click(service.getByText("Dates, tax and notes"));
    fireEvent.change(service.getByLabelText("Sales tax amount ($)"), { target: { value: "32.70" } });
    const total = service.getByRole("status");
    expect(total).toHaveTextContent("Total$365.30");
    fireEvent.click(service.getByRole("button", { name: "Add a line" }));
    expect(total).toHaveTextContent("Subtotal$332.60");
    const materials = within(service.getByRole("group", { name: "Line 2" }));
    fireEvent.change(materials.getByLabelText("Description 2"), { target: { value: "Garage lighting materials" } });
    fireEvent.change(materials.getByLabelText(/Qty/), { target: { value: "0.5" } });
    const save = service.getByRole<HTMLButtonElement>("button", { name: "Save estimate" });
    expect(materials.getByLabelText("Unit price")).toHaveValue("");
    fireEvent.submit(save.form!);
    expect(posted).toEqual([]);
    expect(total).toHaveTextContent("Subtotal$332.60");
    fireEvent.change(materials.getByLabelText("Unit price"), { target: { value: "0" } });
    expect(total).toHaveTextContent("Total$365.30");
    fireEvent.change(materials.getByLabelText("Unit price"), { target: { value: "149.97" } });
    expect(total).toHaveTextContent("Total$440.28");
    fireEvent.click(save);
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(posted).toMatchObject([{
      customer_name: "Flint Hollow Workshop",
      estimated_tax: "32.70",
      lines: [
        { description: "Garage installation labor", quantity: "3.500000", unit_price: "95.03" },
        { description: "Garage lighting materials", quantity: "0.500000", unit_price: "149.97" },
      ],
    }]);
  });

  it("keeps a failed estimate draft for retry and opens each new job with a fresh number", async () => {
    const posted: Array<{ estimate_id: string }> = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      if (String(input).endsWith("/books/op/books.estimates.create")) {
        posted.push(JSON.parse(String(init?.body)));
        if (posted.length === 1) return jsonResp({ error: { message: "Try saving again." } }, 422);
      }
      return jsonResp({ ok: true, data: [] });
    });

    function EstimateEntry() {
      const [open, setOpen] = useState(true);
      return <>
        <button onClick={() => setOpen(true)}>New estimate</button>
        <CreateEstimateModal open={open} onClose={() => setOpen(false)} />
      </>;
    }

    renderLiveView("willow-electric", "local_service", <EstimateEntry />);
    const draft = within(await screen.findByTestId("create-estimate-drawer"));
    const firstId = draft.getByText(/^EST-/).textContent;
    fireEvent.change(draft.getByLabelText("Customer"), { target: { value: "Alder Switch" } });
    fireEvent.change(draft.getByLabelText("Job"), { target: { value: "Outlet inspection" } });
    fireEvent.change(draft.getByLabelText("Description 1"), { target: { value: "Warranty inspection" } });
    fireEvent.change(draft.getByLabelText("Unit price"), { target: { value: "0" } });
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByTestId("create-estimate-drawer")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "New estimate" }));
    const drawerElement = await screen.findByTestId("create-estimate-drawer");
    const drawer = within(drawerElement);
    expect(drawer.getByText(/^EST-/)).toHaveTextContent(firstId!);
    expect(drawer.getByLabelText("Customer")).toHaveValue("Alder Switch");
    expect(drawer.getByRole("status")).toHaveTextContent("$0.00");
    fireEvent.click(drawer.getByRole("button", { name: "Save estimate" }));
    await waitFor(() => expect(posted).toHaveLength(1));
    await waitFor(() => expect(drawer.getByRole("button", { name: "Save estimate" })).toBeEnabled());
    expect(drawer.getByText(/^EST-/)).toHaveTextContent(firstId!);
    expect(drawer.getByLabelText("Customer")).toHaveValue("Alder Switch");
    expect(drawer.getByLabelText("Description 1")).toHaveValue("Warranty inspection");
    expect(drawer.getByLabelText("Unit price")).toHaveValue("0");

    fireEvent.click(drawer.getByRole("button", { name: "Save estimate" }));
    await waitFor(() => expect(drawerElement).not.toBeInTheDocument());
    expect(posted[1]).toEqual(posted[0]);
    expect(posted[1]).toMatchObject({ estimate_id: firstId, lines: [{ unit_price: "0.00" }] });

    fireEvent.click(screen.getByRole("button", { name: "New estimate" }));
    const next = within(await screen.findByTestId("create-estimate-drawer"));
    const nextId = next.getByText(/^EST-/).textContent;
    expect(nextId).toBeTruthy();
    expect(nextId).not.toBe(firstId);
    expect(next.getByLabelText("Customer")).toHaveValue("");
    expect(next.getByLabelText("Unit price")).toHaveValue("");
    fireEvent.change(next.getByLabelText("Customer"), { target: { value: "Birch Workshop" } });
    fireEvent.change(next.getByLabelText("Job"), { target: { value: "Outlet replacement" } });
    fireEvent.change(next.getByLabelText("Description 1"), { target: { value: "Replace an outlet" } });
    fireEvent.change(next.getByLabelText("Unit price"), { target: { value: "110" } });
    expect(next.getByRole("status")).toHaveTextContent("$110.00");
    fireEvent.click(next.getByRole("button", { name: "Save estimate" }));
    await waitFor(() => expect(posted).toHaveLength(3));
    expect(posted[2]).toMatchObject({ estimate_id: nextId, customer_name: "Birch Workshop", lines: [{ unit_price: "110.00" }] });
  });

  it("previews each asset with the chosen date and posts only the reviewed amounts", async () => {
    const posts: Record<string, unknown>[] = [];
    const onClose = vi.fn();
    const lines = [
      { asset_id: "A", asset_name: "Breeding herd", total_depreciation: "2700.00" },
      { asset_id: "B", asset_name: "Orchard tractor", total_depreciation: "3445.05" },
    ];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      if (!String(input).includes("/books/op/books.assets.")) return jsonResp({ ok: true, data: {} });
      const request = JSON.parse(String(init?.body));
      if (String(input).endsWith("books.assets.depreciate")) {
        posts.push(request);
        if (posts.length === 1) {
          return jsonResp({ error: { message: "Depreciation has changed. Review the updated amounts before posting." } }, 422);
        }
      }
      return jsonResp({ ok: true, data: {
        ...request, lines, idempotent_replay: request.tax_year === 2023,
        total_depreciation: "6145.05", section_179_carryforward: "0.00",
      } });
    });
    renderLiveView("cedar-ridge", "ag_farm", <RunDepreciationModal open onClose={onClose} />);
    const drawer = within(await screen.findByTestId("run-depreciation-drawer"));
    fireEvent.change(drawer.getByLabelText("Tax year"), { target: { value: "2023" } });
    await drawer.findByText("Posted Dec 31, 2023");
    expect(drawer.queryByRole("button", { name: /^Post/ })).toBeNull();
    fireEvent.change(drawer.getByLabelText("Tax year"), { target: { value: "2025" } });
    fireEvent.change(drawer.getByLabelText("Posting date"), { target: { value: "2025-11-30" } });
    await drawer.findByText("To post Nov 30, 2025");
    expect(drawer.getByText("Orchard tractor").closest("tr")).toHaveTextContent("$3,445.05");
    expect(drawer.getByText("Breeding herd").closest("tr")).toHaveTextContent("$2,700.00");
    expect(posts).toHaveLength(0);
    fireEvent.click(drawer.getByRole("button", { name: "Post $6,145.05" }));
    expect(await drawer.findByRole("alert")).toHaveTextContent("Review the updated amounts");
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.click(await drawer.findByRole("button", { name: "Post $6,145.05" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(posts[1]).toMatchObject({
      tax_year: 2025, posting_date: "2025-11-30",
      reviewed: { lines, posting_date: "2025-11-30", total_depreciation: "6145.05" },
    });
  });

  it("keeps receipts, taxable amounts, expense accounts and review flags on their own Schedule F lines", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (!url.pathname.endsWith("/finance/schedule-f")) return jsonResp({ ok: true, data: {} });
      return jsonResp({ ok: true, data: {
        part_i_income: [
          { line: "3a", label: "Cooperative distributions", amount: "2400.00" },
          { line: "3b", label: "Taxable cooperative distributions", amount: "2100.00" },
          { line: "4a", label: "Agricultural program payments", amount: "770.00" },
          { line: "4b", label: "Taxable program payments", amount: "0" },
        ],
        part_ii_expenses: [
          { line: "18", label: "Freight and trucking", amount: "0" },
          { line: "19", label: "Gasoline, fuel, and oil", amount: "1596.00", accounts: [
            { account_code: "6190", account_name: "Diesel", amount: "1500.00" },
            { account_code: "6191", account_name: "Oil", amount: "96.00" },
          ] },
        ],
      } });
    });
    renderLiveView("orchard", "ag_farm", <ReportsCpaView />);
    await screen.findByText("Cooperative distributions");
    fireEvent.click(screen.getByTestId("schedule-f-hide-empty-btn"));
    const row = (line: string) => within(screen.getByTestId("schedule-f-statement")).getByText(line).closest("tr")!;
    expect(row("3a").querySelector('[data-label="Received"]')).toHaveTextContent("$2,400.00");
    expect(row("3b").querySelector('[data-label="Taxable"]')).toHaveTextContent("$2,100.00");
    expect(row("4b").querySelector('[data-label="Taxable"]')).toHaveTextContent("Needs review");
    expect(row("19").querySelector('[data-code="6190"]')).toHaveTextContent("Diesel");
    expect(row("19").querySelector('[data-code="6191"]')).toHaveTextContent("Oil");
    expect(row("19").querySelector(".money")).toHaveTextContent("$1,596.00");
    expect(row("19").querySelector('[data-label="Taxable"]')).toBeNull();
    expect(screen.queryByText("Freight and trucking")).toBeNull();
    fireEvent.click(screen.getByTestId("schedule-f-hide-empty-btn"));
    expect(row("18")).toHaveTextContent("$0.00");
  });

  it("keeps the chosen dates per company and includes December depreciation only within the selected dates", async () => {
    const year = new Date().getFullYear();
    const yearEnd = `${year}-12-31`;
    const queries: URLSearchParams[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/finance/schedule-f")) {
        queries.push(url.searchParams);
        return jsonResp({ ok: true, data: {
          part_i_income: [], part_ii_expenses: [],
          net_farm_profit_line_34: url.searchParams.get("to") === yearEnd ? "11727.38" : "17872.43",
        } });
      }
      return jsonResp({ ok: true, data: {} });
    });
    const renderReports = (tenant: string) => renderLiveView(tenant, "ag_farm", <ReportsCpaView />);
    const reports = renderReports("cedar-ridge");
    expect(await screen.findByTestId("schedule-f-net-profit")).toHaveTextContent("$11,727.38");
    expect(queries.at(-1)?.get("to")).toBe(yearEnd);
    fireEvent.click(screen.getByTitle("Choose custom report date range"));
    fireEvent.change(screen.getByLabelText("Report start date"), { target: { value: `${year - 1}-12-05` } });
    fireEvent.change(screen.getByLabelText("Report end date"), { target: { value: `${year}-12-15` } });
    await waitFor(() => expect(screen.getByTestId("schedule-f-net-profit")).toHaveTextContent("$17,872.43"));
    reports.unmount();
    rememberAnnualPosting("cedar-ridge", yearEnd);
    const other = renderReports("second-farm");
    expect(await screen.findByTestId("schedule-f-net-profit")).toHaveTextContent("$11,727.38");
    other.unmount();
    const custom = renderReports("cedar-ridge");
    expect(await screen.findByTestId("schedule-f-net-profit")).toHaveTextContent("$17,872.43");
    expect(queries.at(-1)?.get("from")).toBe(`${year - 1}-12-05`);
    expect(queries.at(-1)?.get("to")).toBe(`${year}-12-15`);
    expect(queries.at(-1)?.has("tax_year")).toBe(false);
    expect(screen.getByTitle("Choose custom report date range")).toHaveTextContent(`Dec 5, ${year - 1} – Dec 15, ${year}`);
    fireEvent.click(screen.getByRole("button", { name: `View all of ${year}` }));
    await waitFor(() => expect(screen.getByTestId("schedule-f-net-profit")).toHaveTextContent("$11,727.38"));
    custom.unmount();
    renderReports("cedar-ridge");
    expect(await screen.findByTestId("schedule-f-net-profit")).toHaveTextContent("$11,727.38");
    expect(screen.getByTestId(`tax-year-${year}-btn`)).toHaveAttribute("aria-pressed", "true");
    const print = vi.spyOn(window, "print").mockImplementation(() => {});
    fireEvent.click(screen.getByTestId("schedule-f-print-btn"));
    expect(print).toHaveBeenCalledOnce();
  });

  it("compares the signed effect of each account on profit in both the report and its totals", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (!url.pathname.endsWith("/finance/statements")) return jsonResp({ ok: true, data: {} });
      const cash = url.searchParams.get("basis") === "cash";
      return jsonResp({ ok: true, data: {
        income_statement: {
          account_sections: { "4120": "revenue", "6170": "opex", "6190": "cogs", "5110": "variance", "6110": "fx" },
          account_balances: cash
            ? { "4120": "21683", "6190": "1596", "5110": "25", "6110": "-30" }
            : { "4120": "31503", "6170": "2480", "6190": "2786", "5110": "25", "6110": "-30" },
          total_revenue: cash ? "21683" : "31503",
          net_income: cash ? "20092" : "26242",
        },
        balance_sheet: {},
        trial_balance: { lines: [
          { account: "6170", name: "Fertilizers & Lime" }, { account: "6190", name: "Fuel" },
          { account: "5110", name: "Variance" }, { account: "6110", name: "Exchange gain" },
        ] },
      } });
    });
    renderLiveView("cedar-ridge", "ag_farm", <ReportsCpaView />);
    fireEvent.click(await screen.findByTestId("tab-pnl"));
    fireEvent.click(screen.getByRole("button", { name: "Compare" }));
    const comparison = within(await screen.findByTestId("cash-accrual-bridge-statement"));
    expect((await comparison.findByText("Net income")).closest("tr")).toHaveTextContent("-$6,150.00");
    expect(comparison.getByText("Fertilizers & Lime").closest("tr")).toHaveTextContent("-$2,480.00$0.00+$2,480.00");
    expect(comparison.getByText("Fuel").closest("tr")).toHaveTextContent("+$1,190.00");
    expect(comparison.getByText("Variance").closest("tr")).toHaveTextContent("-$25.00");
    expect(comparison.getByText("Exchange gain").closest("tr")).toHaveTextContent("$30.00$30.00");
    fireEvent.click(screen.getByTestId("basis-cash-btn"));
    expect(await screen.findByTestId("pnl-statement")).toBeInTheDocument();
  });

  it("shows the saved statement and keeps unmatched items open even if their amounts cancel", async () => {
    const requests: Record<string, unknown>[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      if (String(input).endsWith("/books/op/books.accounts.list")) return farmAccounts();
      if (!String(input).endsWith("/books/op/books.reconcile.status")) return jsonResp({ ok: true, data: {} });
      const params = JSON.parse(String(init?.body));
      requests.push(params);
      const offsetting = params.account_code === "2050";
      return jsonResp({ ok: true, data: {
        statement_opening: "42800.00", statement_closing: offsetting ? "42800.00" : "46760.85",
        books_balance: "58754.05", cleared_balance: "42800.00",
        reconciliation_difference: offsetting ? "0.00" : "-3960.85",
        unmatched_statement_lines: [{}, {}, {}, {}], outstanding_book_items: [],
        modified_cleared_warnings: [], is_reconciled: false, status: "unreconciled",
      } });
    });
    renderLiveView("cedar-ridge", "ag_farm", <BankingReconView />);
    fireEvent.click(screen.getByTestId("tab-bank-feed-recon"));
    const bar = await screen.findByTestId("banking-reconcile-summary-bar");
    await waitFor(() => expect(bar).toHaveTextContent("4 transactions to match"));
    expect(bar).toHaveTextContent("-$3,960.85");
    expect(requests[0]).toEqual({ account_code: "1100", cutoff_date: expect.any(String) });
    fireEvent.click(within(bar).getByRole("button"));
    expect(screen.getByLabelText("Starting balance")).toHaveValue("42800.00");
    expect(screen.getByLabelText("Ending balance")).toHaveValue("46760.85");
    expect(screen.getByTestId("confirm-lock-reconciliation-btn")).toBeDisabled();
    fireEvent.keyDown(window, { key: "Escape" });
    fireEvent.change(screen.getByTestId("banking-account-select"), { target: { value: "2050" } });
    await waitFor(() => expect(screen.getByTestId("banking-reconcile-summary-bar")).toHaveTextContent("$0.00"));
    fireEvent.click(screen.getByRole("button", { name: "Review statement" }));
    expect(screen.getByTestId("banking-reconcile-drawer")).toHaveTextContent("4 transactions to match");
    expect(screen.getByTestId("confirm-lock-reconciliation-btn")).toBeDisabled();
  });

  it("requires real balances and keeps a rejected close inside the statement drawer", async () => {
    const closes: Record<string, unknown>[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      if (String(input).endsWith("/books/op/books.accounts.list")) return farmAccounts();
      if (String(input).endsWith("/books/op/books.reconcile.complete")) {
        closes.push(JSON.parse(String(init?.body)));
        return jsonResp({ error: { message: "An entry changed. Check your matches." } }, 422);
      }
      if (!String(input).endsWith("/books/op/books.reconcile.status")) return jsonResp({ ok: true, data: {} });
      const params = JSON.parse(String(init?.body));
      const ready = !!params.statement_opening && !!params.statement_closing;
      return jsonResp({ ok: true, data: {
        statement_opening: params.statement_opening ?? "0", statement_closing: params.statement_closing ?? "0",
        cleared_balance: "0", books_balance: "0", reconciliation_difference: "0",
        unmatched_statement_lines: [], outstanding_book_items: [], modified_cleared_warnings: [],
        is_reconciled: ready, status: ready ? "ready_to_lock" : "missing_statement",
      } });
    });
    renderLiveView("cedar-ridge", "ag_farm", <BankingReconView />);
    fireEvent.click(screen.getByTestId("tab-bank-feed-recon"));
    await screen.findByText("Enter statement balances");
    expect(screen.getByTestId("banking-reconcile-summary-bar")).not.toHaveTextContent("$0.00");
    fireEvent.click(screen.getByRole("button", { name: "Review statement" }));
    const lock = screen.getByTestId("confirm-lock-reconciliation-btn");
    expect(lock).toBeDisabled();
    const starting = screen.getByLabelText("Starting balance");
    expect(starting).toHaveValue("");
    fireEvent.change(starting, { target: { value: "$1,235.00" } });
    fireEvent.change(screen.getByLabelText("Ending balance"), { target: { value: "bad" } });
    expect(lock).toBeDisabled();
    fireEvent.change(screen.getByLabelText("Ending balance"), { target: { value: "0" } });
    await waitFor(() => expect(lock).toBeEnabled());
    fireEvent.click(lock);
    const drawer = screen.getByTestId("banking-reconcile-drawer");
    expect(await within(drawer).findByRole("alert")).toHaveTextContent("An entry changed. Check your matches.");
    expect(closes[0]).toMatchObject({
      statement_opening: "1235.00", statement_closing: "0.00", utc_offset_minutes: -new Date().getTimezoneOffset() || 0,
    });
    fireEvent.change(screen.getByLabelText("Statement date"), { target: { value: "2025-03-31" } });
    await within(drawer).findByText("Enter statement balances");
    expect(starting).toHaveValue("");
    expect(lock).toBeDisabled();
  });

  it("BankingReconView switches accounts (2050/2310), imports with format+raw_content+source_label (NOT content_base64), and sends line_id on match/unmatch", async () => {
    const requests: CapturedRequest[] = [];
    let matchedEntryAvailable = false;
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
      if (url.pathname.endsWith("/finance/journal")) {
        const entries = matchedEntryAvailable && url.searchParams.get("q") === "JE-490" ? [{
          id: "JE-490", date: "2026-06-08", description: "Wire settlement", reference: "WIRE-490",
          account_delta: "1500.00", running_balance: "1500.00", cleared_on: "2026-06-08",
          lines: [{ account: "2050", account_name: "Chase Business Card", debit: "1500.00", credit: "0.00", memo: "Wire settlement" }],
        }] : [];
        return jsonResp({ ok: true, data: { entries, total: entries.length } });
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

    const { container } = renderLiveView("callahan-farm", "ag_farm", <><BankingReconView /><PropertiesInspector /></>);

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

    fireEvent.click(screen.getByText("Matched Wire Deposit"));
    const inspector = await screen.findByTestId("properties-inspector");
    fireEvent.click(within(inspector).getByRole("button", { name: "Open matched entry" }));
    await screen.findByText("The matched entry couldn’t be found in this account.");
    expect(within(inspector).getByText("Bank Statement Line")).toBeVisible();
    expect(screen.getByTestId("tab-bank-feed-recon")).toHaveAttribute("aria-selected", "true");
    matchedEntryAvailable = true;
    fireEvent.click(within(inspector).getByRole("button", { name: "Open matched entry" }));
    await screen.findByText("Checkbook Register Entry");
    expect(screen.getByTestId("inspector-record-id")).toHaveTextContent("JE-490");
    expect(acctSelect).toHaveValue("2050");
    expect(requests.some(request => {
      const params = new URLSearchParams(request.search);
      return request.path.endsWith("/finance/journal") && params.get("company") === "US01" &&
        params.get("account") === "2050" && params.get("q") === "JE-490";
    })).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "Close Properties Inspector" }));
    fireEvent.click(screen.getByTestId("tab-bank-feed-recon"));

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
    fireEvent.click(screen.getByRole("button", { name: /^Match$/i }));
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

  it("keeps a typed expense separate from a check paying multiple bills and records the landed cost", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      if (String(input).endsWith("/books/op/books.accounts.list")) return farmAccounts();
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
        return jsonResp({ ok: true, data: { check_id: "CHK-5001", check_number: "1099", issue_method: "queued", status: "issued" } });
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
      if (url.pathname.endsWith("/books/op/books.receipts_po.list")) {
        const receipt = (gr_id: string, po_id: string, part_id: string) => ({
          gr_id, po_id, receipt_date: "2026-06-02", plant: "P1",
          lines: [{
            part_id, quantity_received: "40", unit: "ea", storage_location: "Bin 12",
            extended_value: { amount: "3200.00", currency: "USD" },
          }],
        });
        return jsonResp({ ok: true, data: [
          receipt("GR-901", "PO-901", "BRKT-22"),
          receipt("GR-902", "PO-901", "BRKT-24"),
          receipt("GR-903", "PO-902", "BRKT-26"),
        ] });
      }
      if (url.pathname.endsWith("/master/purchase-orders")) {
        const order = (id: string, status: string) => ({ id, version: 1, archived: false, data: {
          id, company: "US01", plant_id: "P1", vendor_id: "V-BRKT", order_date: "2026-05-20", currency: "USD", status,
          lines: [{ line_no: 10, item_id: "BRKT-22", description: "Steel bracket", unit: "ea", unit_cost: "80.00", qty_ordered: "40", qty_received: "40" }],
        } });
        return jsonResp({ ok: true, data: { items: [order("PO-899", "issued"), order("PO-901", "received"), order("PO-902", "received")], total: 3 } });
      }
      if (url.pathname.endsWith("/master/vendors")) {
        return jsonResp({
          ok: true,
          data: { items: [
            { id: "V-DHL", version: 1, archived: false, data: { id: "V-DHL", code: "V-DHL", name: "DHL Global Forwarding" } },
            { id: "V-BRKT", version: 1, archived: false, data: { id: "V-BRKT", code: "V-BRKT", name: "Bracketworks Supply" } },
          ], total: 2 },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveView("toby-gizmo", "hardware_d2c", <MoneyOutView />);

    // Bills lead with the vendor, never the internal bill id
    expect((await screen.findAllByText("Frontier Ag Co-op")).length).toBeGreaterThan(0);
    expect(screen.queryByText("BILL-701")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: /POs & Landed Cost/i }));
    expect(await screen.findByTestId("po-row-PO-901")).toHaveTextContent("Bracketworks Supply");
    await waitFor(() => {
      expect(Array.from(document.querySelectorAll("#live-po-list option"), (o) => o.textContent)).toEqual([
        "PO-901 — Bracketworks Supply",
        "PO-902 — Bracketworks Supply",
        "PO-899 — Bracketworks Supply",
      ]);
    });
    fireEvent.change(screen.getByLabelText(/^Purchase Order$/i), { target: { value: "PO-901" } });
    const grInput = await screen.findByTestId("landed-goods-receipt");
    const submit = screen.getByTestId("capitalize-landed-cost-btn");
    const po = screen.getByLabelText(/^Purchase Order$/i);
    await screen.findByRole("button", { name: "GR-901" });
    expect(screen.getByLabelText(/Freight & Brokerage/i)).toHaveDisplayValue("");
    expect(screen.getByLabelText(/Customs Duty \/ Tariff/i)).toHaveDisplayValue("");
    expect(grInput).toHaveValue("");
    fireEvent.change(screen.getByLabelText(/Freight & Brokerage/i), { target: { value: "480.00" } });
    expect(submit).toBeDisabled();
    fireEvent.change(po, { target: { value: "PO-902" } });
    const selected = screen.getByTestId("landed-goods-receipt");
    expect(selected).toHaveAttribute("data-value", "GR-903");
    expect(submit).toBeEnabled();
    fireEvent.change(selected, { target: { value: "different receipt" } });
    expect(submit).toBeDisabled();
    fireEvent.change(po, { target: { value: "PO-999" } });
    expect(screen.getByTestId("landed-goods-receipt")).toHaveValue("");
    expect(submit).toBeDisabled();
    fireEvent.change(po, { target: { value: "PO-901" } });
    expect(submit).toBeDisabled();
    fireEvent.focus(screen.getByTestId("landed-goods-receipt"));
    fireEvent.click(
      within(await screen.findByTestId("landed-goods-receipt-listbox")).getByRole("option", {
        name: /BRKT-22/,
      }),
    );
    expect(submit).toBeEnabled();
    fireEvent.change(screen.getByLabelText(/Customs Duty \/ Tariff/i), { target: { value: "215.50" } });
    fireEvent.change(screen.getByLabelText(/Duty Classification/i), { target: { value: "customs_duty" } });
    fireEvent.change(screen.getByLabelText(/Allocation Basis/i), { target: { value: "by_weight" } });
    await screen.findByRole("option", { name: /DHL Global Forwarding/ });
    fireEvent.change(screen.getByLabelText(/Carrier \/ broker/i), { target: { value: "V-DHL" } });
    fireEvent.click(screen.getByTestId("capitalize-landed-cost-btn"));

    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/procure/landed-cost"))).toBe(true);
    });
    const lcReq = requests.find((r) => r.path.endsWith("/procure/landed-cost"))!;
    expect(lcReq.method).toBe("POST");
    expect(requests.filter((r) => r.path.endsWith("/books/op/books.receipts_po.list")).map((r) => r.body))
      .toContainEqual({});
    expect(requests.some((r) => /books\.po\./.test(r.path))).toBe(false);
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

    fireEvent.click(screen.getByTestId("tab-checks"));
    const memo = () => document.getElementById("chk-memo")!;
    fireEvent.change(screen.getByLabelText("Pay to the order of"), { target: { value: "Lakeshore Fuel" } });
    fireEvent.change(memo(), { target: { value: "Diesel for combine" } });
    fireEvent.change(screen.getByLabelText("Amount"), { target: { value: "250.00" } });
    expect(screen.getByLabelText("Category account")).toHaveValue("");
    fireEvent.click(screen.getByTestId("write-print-check-btn"));
    expect(requests.some((r) => r.path.endsWith("/books/op/books.checks.write"))).toBe(false);
    expect(screen.queryByTestId("check-bill-checkbox-BILL-701")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /Pay bills \(/ }));
    expect(screen.getByTestId("write-print-check-btn")).toBeDisabled();
    expect(screen.queryByLabelText("Pay to the order of")).toBeNull();
    fireEvent.click(await screen.findByTestId("check-bill-checkbox-BILL-701"));
    expect(memo()).toHaveValue("BILL-701");
    fireEvent.change(memo(), { target: { value: "Parts" } });
    fireEvent.click(screen.getByRole("button", { name: "New expense" }));
    expect(screen.getByLabelText("Pay to the order of")).toHaveValue("Lakeshore Fuel");
    expect(screen.getByLabelText("Amount")).toHaveValue("250.00");
    expect(memo()).toHaveValue("Diesel for combine");
    fireEvent.click(screen.getByRole("button", { name: /Pay bills \(/ }));
    expect(memo()).toHaveValue("Parts");
    fireEvent.click(screen.getByTestId("check-bill-checkbox-BILL-702"));
    fireEvent.click(screen.getByTestId("write-print-check-btn"));

    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.checks.write"))).toBe(true);
    });
    const checkReq = requests.find((r) => r.path.endsWith("/books/op/books.checks.write"))!;
    expect(checkReq.body).toMatchObject({
      issue_method: "queued",
      check_number: "1099",
      bank_account_code: "1100",
      payee_name: "Frontier Ag Co-op",
      memo: "BILL-701, BILL-702",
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

  it("makes and receives a purchase order in Money Out with Purchasing's drawers, then shows the new receipt", async () => {
    const requests: CapturedRequest[] = [];
    let received = false;
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const body = typeof init?.body === "string" && init.body ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body });
      const list = (items: Array<{ id: string; [key: string]: unknown }>) =>
        jsonResp({ ok: true, data: { items: items.map((data) => ({ id: data.id, version: 1, archived: false, data })), total: items.length } });
      if (url.pathname.endsWith("/master/purchase-orders")) {
        return list([{
          id: "PO-903", company: "US01", plant_id: "P1", vendor_id: "V-BRKT", order_date: "2026-12-01",
          currency: "USD", status: received ? "received" : "issued",
          lines: [{ line_no: 10, item_id: "BRKT-30", description: "Steel bracket", unit: "ea", unit_cost: "12.50", qty_ordered: "25", qty_received: received ? "25" : "0" }],
        }]);
      }
      if (url.pathname.endsWith("/master/vendors")) {
        return list([{ id: "V-BRKT", company: "US01", code: "BRKT", name: "Bracketworks Supply", currency: "USD" }]);
      }
      if (url.pathname.endsWith("/master/plants")) {
        return list([{ id: "P1", plant_id: "P1", company: "US01", name: "Main plant", country_iso2: "US", timezone: "America/Chicago", calendar_code: "US_STD" }]);
      }
      if (url.pathname.endsWith("/master/items")) {
        return list([{ id: "BRKT-30", company: "US01", sku: "BRKT-30", name: "Steel bracket", kind: "purchased", base_unit: "ea", standard_unit_cost_6dp: "12.500000", default_sell_price: "20.00" }]);
      }
      if (url.pathname.endsWith("/books/op/books.receipts_po.list")) {
        return jsonResp({ ok: true, data: received ? [{
          gr_id: "GR-930", po_id: "PO-903", plant: "P1", vendor_id: "V-BRKT", receipt_date: "2026-12-17",
          lines: [{ part_id: "BRKT-30", quantity_received: "25", unit: "ea", extended_value: { amount: "312.50", currency: "USD" } }],
        }] : [] });
      }
      if (url.pathname.endsWith("/procure/purchase-orders/PO-903/receive")) {
        received = true;
        return jsonResp({ ok: true, data: { gr_id: "GR-930" } });
      }
      if (url.pathname.endsWith("/procure/purchase-orders")) {
        return jsonResp({ ok: true, data: { id: body.id, status: body.status } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveView("toby-gizmo", "hardware_d2c", <MoneyOutView />);
    fireEvent.click(screen.getByRole("button", { name: /POs & Landed Cost/i }));
    const row = await screen.findByTestId("po-row-PO-903");
    expect(row).toHaveTextContent("Bracketworks Supply");
    expect(row).toHaveTextContent("25 ea Steel bracket");

    fireEvent.click(screen.getByRole("button", { name: "New Purchase Order" }));
    const drawer = within(await screen.findByTestId("new-po-modal"));
    await waitFor(() => expect(drawer.getByLabelText("Supplier")).toHaveValue("V-BRKT"));
    fireEvent.change(drawer.getByPlaceholderText("Choose or enter part ID"), { target: { value: "BRKT-30" } });
    expect(drawer.getByDisplayValue("Steel bracket")).toBeInTheDocument();
    fireEvent.click(drawer.getByRole("button", { name: "Issue Purchase Order" }));
    await waitFor(() => expect(screen.queryByTestId("new-po-modal")).toBeNull());
    const created = requests.find((r) => r.method === "POST" && r.path.endsWith("/procure/purchase-orders"))!;
    expect(created.body).toMatchObject({
      vendor_id: "V-BRKT",
      plant_id: "P1",
      status: "issued",
      lines: [{ item_id: "BRKT-30", description: "Steel bracket", qty_ordered: "10", unit: "ea", unit_cost: "12.50" }],
    });

    const receiptLoads = () => requests.filter((r) => r.path.endsWith("/books/op/books.receipts_po.list")).length;
    const loadsBefore = receiptLoads();
    fireEvent.click(screen.getByTestId("po-receive-btn-PO-903"));
    const receive = within(await screen.findByTestId("receive-po-modal"));
    expect(receive.getByText("Receive Delivery · PO-903")).toBeInTheDocument();
    fireEvent.click(receive.getByRole("button", { name: "Confirm Receipt" }));
    await waitFor(() => expect(screen.queryByTestId("receive-po-modal")).toBeNull());
    expect(requests.find((r) => r.path.endsWith("/procure/purchase-orders/PO-903/receive"))!.body).toMatchObject({
      storage_location: "MAIN",
      lines: [{ po_line_no: 10, quantity_received: "25" }],
    });
    expect(await screen.findByRole("button", { name: "GR-930" })).toBeInTheDocument();
    expect(receiptLoads()).toBeGreaterThan(loadsBefore);
    expect(screen.queryByTestId("po-receive-btn-PO-903")).toBeNull();
    expect(requests.some((r) => /books\.po\./.test(r.path))).toBe(false);
  });

  it("matches a new bill to goods received: waiting receipts first, the receipt's supplier, and GR/IR for its value", async () => {
    const posts: Array<Record<string, unknown>> = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const path = new URL(String(input), "http://localhost").pathname;
      const receipt = (gr_id: string, receipt_date: string, part_id: string, quantity_received: string, amount: string) => ({
        gr_id, po_id: "PO-903", plant: "P1", vendor_id: "V-BRKT", receipt_date,
        lines: [{ part_id, quantity_received, unit: "ea", extended_value: { amount, currency: "USD" } }],
      });
      if (path.endsWith("/books/op/books.receipts_po.list")) {
        return jsonResp({ ok: true, data: [
          receipt("GR-920", "2026-12-15", "BRKT-30", "10", "125.00"),
          receipt("GR-930", "2026-12-01", "BRKT-30", "25", "312.50"),
        ] });
      }
      if (path.endsWith("/books/op/books.bills.list")) {
        return jsonResp({ ok: true, data: { bills: [{
          bill_id: "BILL-77", printed_reference: "INV-5521", vendor_id: "V-BRKT", vendor_name: "Bracketworks Supply",
          date: "2026-12-16", due_date: "2027-01-15", amount: "125.00", open_amount: "125.00", status: "open", receipt_id: "GR-920",
        }] } });
      }
      if (path.endsWith("/master/vendors")) {
        return jsonResp({ ok: true, data: { items: [
          { id: "V-BRKT", version: 1, archived: false, data: { id: "V-BRKT", code: "BRKT", name: "Bracketworks Supply" } },
        ], total: 1 } });
      }
      if (path.endsWith("/books/op/books.bills.record")) posts.push(JSON.parse(String(init?.body)));
      return jsonResp({ ok: true, data: [] });
    });
    renderLiveView("toby-gizmo", "hardware_d2c", (
      <NewVendorBillModal open onClose={() => {}} defaultPayeePlaceholder="Supplier"
        coaAccounts={[
          { code: "2110", name: "Receipt Clearing (GR/IR)" },
          { code: "6320", name: "Office Supplies" },
        ]}/>
    ));
    const drawer = within(await screen.findByTestId("new-vendor-bill-drawer"));
    const goods = drawer.getByLabelText("Goods received on this bill (optional)");
    fireEvent.focus(goods);
    const options = () => within(screen.getByTestId("vendor-bill-goods-receipt-listbox")).getAllByRole("option");
    await waitFor(() => expect(options().map((option) => option.textContent)).toEqual([
      "BRKT-30 × 25 ea PO-903 · Dec 1, 2026 $312.50",
      "BRKT-30 × 10 ea PO-903 · Dec 15, 2026 · on bill INV-5521 $125.00",
    ]));
    fireEvent.click(options()[0]);

    expect(drawer.getByLabelText("Vendor Name")).toHaveValue("Bracketworks Supply");
    expect(drawer.getByRole("combobox", { name: "GL Account" })).toHaveValue("2110 — Receipt Clearing (GR/IR)");
    expect(drawer.getByLabelText("Amount ($)")).toHaveValue("312.50");
    fireEvent.click(drawer.getByRole("button", { name: "Post Bill ($312.50)" }));
    await waitFor(() => expect(posts).toHaveLength(1));
    expect(posts[0]).toMatchObject({
      receipt_id: "GR-930",
      vendor_id: "V-BRKT",
      vendor_name: "Bracketworks Supply",
      lines: [{ account_code: "2110", amount: "312.50" }],
    });
  });

  it.each([true, false])("keeps future completions out of field records and allows booked crew notes (online %s)", async (isOnline) => {
    const sync = { ...makeMockOfflineSync(), isOnline };
    const future = "2099-02-10";
    const booked = {
      visit: { visit_id: "STOP-1", route_id: "ROUTE-1", visit_date: future, status: "scheduled" }, issues: [],
      customer: "Juniper Diner", location: "Front window", name: "Window cleaning", total: "85.00", currency: "USD",
    };
    vi.spyOn(globalThis, "fetch").mockImplementation(async input => {
      const path = new URL(String(input), "http://localhost").pathname;
      if (path.endsWith("service.jobs.list")) return jsonResp({ ok: true, data: [booked] });
      if (path.endsWith("service.routes.list")) return jsonResp({ ok: true, data: [
        { route_id: "ROUTE-2", name: "Awning", cadence: "weekly" },
      ] });
      return jsonResp({ ok: true, data: [] });
    });
    renderLiveView("greenline-lawn", "local_service", <MoneyInView offlineSync={sync} />);
    fireEvent.click(await screen.findByRole("button", { name: "Field visits" }));
    const date = await screen.findByLabelText("Visit date");
    expect(await screen.findByRole("option", { name: /Completed · ready to bill/ })).toBeVisible();
    fireEvent.change(date, { target: { value: "2099-02-09" } });
    const outcome = screen.getByLabelText("Visit outcome");
    expect(screen.queryByRole("option", { name: /Completed/ })).toBeNull();
    expect(outcome).toHaveValue("");
    const save = screen.getByRole("button", { name: isOnline ? "Record Visit" : "Queue Visit Offline" });
    expect(save).toBeDisabled();
    fireEvent.submit(save.closest("form")!);
    expect(sync.recordServiceVisit).not.toHaveBeenCalled();
    fireEvent.change(date, { target: { value: future } });
    fireEvent.change(screen.getByLabelText("Add a private crew note"), { target: { value: "Use the side door" } });
    fireEvent.click(screen.getByRole("button", { name: isOnline ? "Save crew details" : "Queue Visit Offline" }));
    await waitFor(() => expect(screen.getByLabelText("Add a private crew note")).toHaveValue(""));
    expect(sync.recordServiceVisit).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      existingVisitId: "STOP-1", status: "scheduled", notes: "Use the side door", visitDate: future,
    }));
  });

  it("Money In reviews the booked and recurring visits together and posts the exact selection", async () => {
    const requests: Record<string, unknown>[] = [];
    const jobs = ["VIS-101", "VIS-102", "VIS-103", "VIS-104"].map((id, index) => ({
      visit: {
        visit_id: id, route_id: index === 0 ? "JOB-101" : "RT-KS-1", visit_date: "2026-06-12",
        status: index === 3 ? "scheduled" : "completed", billed_invoice_id: index === 2 ? "BILLED" : null,
      },
      customer: "Juniper Diner", location: "Front window", name: "Window cleaning",
      subtotal: "85.00", total: "85.00", currency: "USD",
    }));
    const invoice = {
      invoice_id: "BATCH-1", customer_name: "Juniper Diner", visit_ids: ["VIS-101", "VIS-102"],
      grand_total: "170.00", due_date: "2026-06-12",
    };
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/books/op/books.service.jobs.list")) {
        return jsonResp({ ok: true, data: jobs });
      }
      if (url.pathname.endsWith("/books/op/books.service.batch_invoice")) {
        const body = JSON.parse(String(init?.body));
        requests.push(body);
        return jsonResp({ ok: true, data: { ...body, invoices: [invoice], total_subtotal: "170.00", total_tax: "0", total_grand_total: "170.00" } });
      }
      return jsonResp({ ok: true, data: [] });
    });

    renderLiveView("greenline-lawn", "local_service", <MoneyInView offlineSync={makeMockOfflineSync()} />);
    fireEvent.click(await screen.findByRole("button", { name: "Bill 2 visits" }));
    const confirm = await screen.findByRole("button", { name: "Post 1 invoice" });
    expect(requests).toHaveLength(1);
    expect(requests[0]).toMatchObject({
      batch_id: expect.stringMatching(/^BATCH-\d{8}-[A-Z0-9]+$/),
      invoice_date: expect.stringMatching(/^\d{4}-\d{2}-\d{2}$/),
      mode: "completed_visits", preview: true, filter_ids: ["VIS-101", "VIS-102"],
    });
    fireEvent.click(confirm);
    await waitFor(() => expect(requests).toHaveLength(2));
    expect(requests[1]).toEqual({ ...requests[0], preview: false, reviewed_invoices: [invoice] });
  });

  it("shows billed visit dates on the matching invoice and keeps the due and issued dates", async () => {
    const oakridge = {
      customer_id: "CUST-OAKRIDGE", customer_name: "Oakridge Dental Plaza", grand_total: "220.00",
    };
    const invoices = [
      { ...oakridge, invoice_id: "INV-VISIT", date: "2026-12-16", due_date: "2026-12-31" },
      { ...oakridge, invoice_id: "INV-MULCH", date: "2026-12-13", due_date: "2026-12-28", grand_total: "680.00" },
      { ...oakridge, invoice_id: "INV-BATCH", date: "2027-01-04", due_date: "2027-01-19" },
    ];
    const visits = [
      { visit_id: "VIS-1", customer_id: oakridge.customer_id, visit_date: "2026-12-11", billed_invoice_id: "INV-VISIT" },
      { visit_id: "VIS-2", customer_id: "CUST-OTHER", visit_date: "2026-12-10", billed_invoice_id: "INV-MULCH" },
      { visit_id: "VIS-3", customer_id: oakridge.customer_id, visit_date: "2026-12-12" },
      { visit_id: "VIS-4", customer_id: oakridge.customer_id, visit_date: "2027-01-02", billed_invoice_id: "INV-BATCH" },
      { visit_id: "VIS-5", customer_id: oakridge.customer_id, visit_date: "2026-12-29", billed_invoice_id: "INV-BATCH" },
      { visit_id: "VIS-6", customer_id: oakridge.customer_id, visit_date: "2027-01-02", billed_invoice_id: "INV-BATCH" },
    ];
    vi.spyOn(globalThis, "fetch").mockImplementation(async input => {
      const path = new URL(String(input), "http://localhost").pathname;
      if (path.endsWith("/books/op/books.invoices.list")) return jsonResp({ ok: true, data: invoices });
      if (path.endsWith("/books/op/books.service.jobs.list")) {
        return jsonResp({ ok: true, data: visits.map(visit => ({
          visit: { ...visit, route_id: "RT-1", status: "completed" }, issues: [], total: "220.00",
        })) });
      }
      return jsonResp({ ok: true, data: [] });
    });

    renderLiveView("greenline-lawn", "local_service", <MoneyInView offlineSync={makeMockOfflineSync()} />);
    fireEvent.click(await screen.findByTestId("tab-money-in-invoices"));

    const service = within(await screen.findByRole("row", { name: /INV-VISIT/ }));
    expect(await service.findByText("Visit Dec 11, 2026")).toBeVisible();
    expect(service.getByText("Due Dec 31, 2026")).toBeVisible();
    expect(service.getByText("Issued Dec 16, 2026")).toBeVisible();

    const mulch = within(screen.getByRole("row", { name: /INV-MULCH/ }));
    expect(mulch.queryByText(/^Visits? /)).not.toBeInTheDocument();
    expect(mulch.getByText("Due Dec 28, 2026")).toBeVisible();
    expect(mulch.getByText("Issued Dec 13, 2026")).toBeVisible();

    const batch = within(screen.getByRole("row", { name: /INV-BATCH/ }));
    expect(batch.getByText("Visits Dec 29, 2026 and Jan 2, 2027")).toBeVisible();
  });

  it("AssetsLoansTaxView posts payroll as the payroll import takes it, shows each loan's current balance and lists a farm's open CCC loans with its loans", async () => {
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
      if (url.pathname.endsWith("/books/op/books.ag.ccc_loan.list")) {
        return jsonResp({
          ok: true,
          data: [
            {
              loan_id: "CCC-77-1",
              date: "2026-10-15",
              maturity_date: "2027-07-31",
              commodity: "corn",
              crop_year: 2026,
              pledged_bushels: "20000.00",
              loan_rate_per_bushel: "2.2000",
              principal_amount: "44000.00",
              remaining_principal: "44000.00",
              apr_percent: "5.125",
              tax_election: "loan_liability",
              credit_account: "2500",
              origination_journal_id: "JE-CCC-1",
              total_marketing_loan_gain: "0.00",
              notes: "",
              status: "active",
            },
          ],
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveView("callahan-farm", "ag_farm", <AssetsLoansTaxView />);

    // A farm's open CCC loans sit with its other loans
    fireEvent.click(await screen.findByTestId("assets-tab-loans"));
    const cccRow = await screen.findByTestId("ccc-loan-row-CCC-77-1");
    expect(cccRow).toHaveTextContent("Commodity Credit Corporation");
    expect(cccRow).toHaveTextContent("$44,000.00");
    expect(within(cccRow).getByTestId("ccc-loan-settle-CCC-77-1")).toHaveTextContent("Repay / settle");

    // Loans lead with the lender and show `current_principal_balance` ($184,250.75), NOT stale `original_principal` ($320,000.00)
    await waitFor(() => {
      expect(screen.getByText("Farm Credit Services of America")).toBeInTheDocument();
    });
    expect(screen.queryByText("LN-COMBINE-26")).not.toBeInTheDocument();
    expect(screen.getAllByText("$184,250.75").length).toBeGreaterThan(0);
    expect(screen.queryByText("$320,000.00")).not.toBeInTheDocument();

    // Import payroll posts the request the payroll import takes
    fireEvent.click(screen.getByTestId("assets-tab-payroll"));
    fireEvent.click(await screen.findByTestId("payroll-import-btn"));
    const payrollDrawer = await screen.findByTestId("payroll-import-drawer");
    expect(within(payrollDrawer).getByLabelText("Gross wages (6220 Labor Hired)")).toHaveValue("");
    fireEvent.change(within(payrollDrawer).getByLabelText(/Payroll service/i), { target: { value: "Gusto" } });
    fireEvent.change(within(payrollDrawer).getByLabelText(/Reference/i), { target: { value: "PR-2026-06A" } });
    fireEvent.change(within(payrollDrawer).getByLabelText(/Cost center/i), { target: { value: "AG-HARVEST" } });
    fireEvent.change(within(payrollDrawer).getByLabelText(/Gross wages/i), { target: { value: "10000.00" } });
    fireEvent.change(within(payrollDrawer).getByLabelText(/Employee withholdings/i), { target: { value: "2150.00" } });
    fireEvent.change(within(payrollDrawer).getByLabelText(/Employer payroll taxes/i), { target: { value: "765.00" } });
    fireEvent.click(screen.getByRole("button", { name: "Post payroll" }));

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

  it("ReportsCpaView says what did not load, in words, and never shows sample statements when the server fails", async () => {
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
    fireEvent.click(screen.getByTestId("tab-pnl"));
    await waitFor(() => {
      expect(screen.getByTestId("reports-error-banner")).toHaveTextContent("Couldn't load the profit and loss");
      expect(screen.getByTestId("reports-error-banner")).toHaveTextContent("SQLite WAL lock timeout");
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
    fireEvent.click(screen.getByTestId("tab-pnl"));
    await waitFor(() => {
      expect(screen.getByTestId("reports-error-banner")).toHaveTextContent("Session token expired");
      expect(screen.getByTestId("reports-error-banner")).not.toHaveTextContent("401");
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

    // A farm's Reports & CPA opens on Schedule F; the P&L is one tab over
    expect(screen.getByTestId("tab-schedule-f")).toHaveAttribute("aria-selected", "true");
    fireEvent.click(screen.getByTestId("tab-pnl"));
    await waitFor(() => {
      expect(screen.getByTestId("pnl-total-opex")).toHaveTextContent("$30,000.00");
    });

    const pnl = screen.getByTestId("pnl-statement");
    // C12: 5300 is placed in OpEx (2 accounts: 5300 + 6010 = $30,000.00), NOT COGS (1 account: 5010)
    expect(pnl.textContent).toContain("Cost of Goods Sold (1 Account)");
    expect(pnl.textContent).toContain("Operating Expenses (2 Accounts)");
    expect(pnl.textContent).not.toContain("rendered line-by-line");
    expect(screen.getByTestId("pnl-total-variances")).toHaveTextContent("$2,500.00");
    expect(screen.getByTestId("pnl-total-fx")).toHaveTextContent("$750.00");
    expect(screen.getByTestId("pnl-net-income")).toHaveTextContent("$38,250.00");

    // CPA package download passes tenant profile (`profile=ag_farm`)
    fireEvent.click(screen.getByRole("button", { name: /Download CPA package/i }));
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
      const reg = screen.getByTestId("checkbook-register-table");
      expect(reg).toHaveTextContent("Frontier Co-op");
      expect(reg).toHaveTextContent("Seed Corn");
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
    fireEvent.change(within(chkDrawer).getByLabelText("Category"), { target: { value: "6320" } });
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

  it("ReportsCpaView Chart of Accounts CRUD, View Register -> General Ledger, and the year-end close", async () => {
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
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveView("callahan-farm", "ag_farm", <ReportsCpaView />);

    // The year-end steps stay on their own tab, and backups stay with the company, off this page
    expect(screen.queryByTestId("open-manual-je-btn")).not.toBeInTheDocument();
    expect(screen.queryByTestId("books-download-backup-btn")).not.toBeInTheDocument();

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
      company: "US01",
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

    // Year-end close runs in the order the work does: adjust, download the package, post the CPA's
    // adjustments (with Period 13 beside that import), then lock the year
    fireEvent.click(screen.getByTestId("tab-cpa-close"));
    const adjustStep = screen.getByTestId("year-end-step-1");
    expect(within(adjustStep).getByTestId("open-manual-je-btn")).toBeInTheDocument();
    expect(within(adjustStep).getByTestId("open-period-close-btn")).toBeInTheDocument();
    const packageStep = screen.getByTestId("year-end-step-2");
    expect(within(packageStep).getByRole("button", { name: "Download CPA package" })).toBeVisible();
    expect(within(packageStep).getByTestId("cpa-zip-extended-toggle")).toBeChecked();
    expect(within(packageStep).queryByTestId("cpa-import-period-13-toggle")).toBeNull();
    const importStep = screen.getByTestId("year-end-step-3");
    expect(within(importStep).getByTestId("cpa-import-csv-input")).toBeInTheDocument();
    expect(within(importStep).getByTestId("cpa-import-period-13-toggle")).toBeInTheDocument();
    expect(within(screen.getByTestId("year-end-step-4")).getByTestId("lock-prior-tax-year-btn")).toBeInTheDocument();
  });

  it("a farm's Money In opens on Farm Registers and records tickets, contracts, patronage and CCC loans; DisposeAssetModal sends culled_head_count; MoneyOutView 1099 IRIS", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      if (String(input).endsWith("/books/op/books.accounts.list")) return farmAccounts();
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/books/op/books.company.branding")) {
        return jsonResp({
          ok: true,
          data: { legal_name: "Callahan Farms LLC", tax_id: "47-1234567" },
        });
      }
      if (url.pathname.endsWith("/finance/1099-iris")) {
        return jsonResp({
          ok: true,
          data: {
            format: "csv",
            tax_year: new Date().getFullYear(),
            payer_legal_name: "Callahan Farms LLC",
            payer_tin: "47-1234567",
            nec_count: 2,
            misc_count: 0,
            total_1099_nec: "4200.00",
            total_1099_misc_rent: "0.00",
            content: "TIN,NAME,AMOUNT\n",
            csv_content: "TIN,NAME,AMOUNT\n",
            xml_content: "<iris/>",
            rows: [],
            missing_w9_vendor_ids: ["V-LANDLORD-9"],
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    // 1. Money In opens on Farm Registers for a farm and posts each register's record
    const agView = renderLiveView(
      "callahan-farm",
      "ag_farm",
      <MoneyInView offlineSync={makeMockOfflineSync()} />,
    );
    expect(await screen.findByTestId("farm-registers-panel")).toBeInTheDocument();
    const farmTab = screen.getByTestId("tab-money-in-farm");
    expect(farmTab.parentElement?.firstElementChild).toBe(farmTab);
    expect(farmTab).toHaveClass("active");

    // 1a. Grain Scale Ticket -> books.ag.grain.ticket.record
    fireEvent.click(screen.getByTestId("farm-add-ticket-btn"));
    await waitFor(() => expect(screen.getByLabelText("Deposit Into Account")).toHaveValue("1100"));
    fireEvent.click(await screen.findByRole("button", { name: "Post Scale Ticket" }));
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

    // 1b. IRC § 453 Deferred Contract -> books.ag.grain.contract.upsert
    fireEvent.click(screen.getByTestId("farm-tab-contracts"));
    fireEvent.click(screen.getByTestId("farm-add-contract-btn"));
    fireEvent.click(await screen.findByRole("button", { name: "Save Contract" }));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.ag.grain.contract.upsert"))).toBe(true);
    });
    const contractReq = requests.find((r) => r.path.endsWith("/books/op/books.ag.grain.contract.upsert"))!;
    expect(contractReq.body).toMatchObject({
      buyer_name: "Cargill Grain Elevator",
      contract_kind: "deferred_payment_sec453",
      contracted_bushels: "10000.00",
      cash_price: "4.5500",
    });
    expect(String((contractReq.body as Record<string, unknown>).deferred_payment_date)).toMatch(/-01-15$/);

    // 1c. 1099-PATR Co-op Patronage -> books.ag.patronage.record
    fireEvent.click(screen.getByTestId("farm-tab-patronage"));
    fireEvent.click(screen.getByTestId("farm-add-patronage-btn"));
    fireEvent.click(await screen.findByRole("button", { name: "Post 1099-PATR" }));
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
    fireEvent.click(screen.getByTestId("farm-tab-ccc"));
    fireEvent.click(screen.getByTestId("farm-add-ccc-btn"));
    fireEvent.change(await screen.findByLabelText(/^Tax Election$/i), { target: { value: "section77_income" } });
    fireEvent.click(screen.getByRole("button", { name: "Post CCC Loan" }));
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
    await waitFor(() => expect(screen.getByLabelText("Proceeds GL Account")).toHaveValue("1100"));
    fireEvent.change(screen.getByLabelText(/Cull Head Count/i), { target: { value: "12" } });
    fireEvent.click(screen.getByRole("button", { name: /Post Form 4797 Disposal/i }));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.assets.dispose"))).toBe(true);
    });
    const dispReq = requests.find((r) => r.path.endsWith("/books/op/books.assets.dispose"))!;
    expect((dispReq.body as Record<string, unknown>).culled_head_count).toBe(12);
    expect(dispReq.body as Record<string, unknown>).not.toHaveProperty("head_count_disposed");
    dispView.unmount();

    // 3. MoneyOutView 1099 IRIS -> calls /finance/1099-iris with zero hardcoded Omaha strings + missing_w9_vendor_ids toast
    renderLiveView("callahan-farm", "ag_farm", <MoneyOutView />);
    fireEvent.click(screen.getByTestId("tab-1099-summary"));
    await waitFor(() => {
      expect(screen.getByTestId("download-1099-iris-csv-btn")).not.toBeDisabled();
    });
    fireEvent.click(screen.getByTestId("download-1099-iris-csv-btn"));
    await waitFor(() => {
      expect(
        requests.some(
          (r) =>
            r.path.endsWith("/finance/1099-iris") &&
            (r.body as Record<string, unknown> | undefined)?.preview === false,
        ),
      ).toBe(true);
    });
    const irisReq = requests.find(
      (r) =>
        r.path.endsWith("/finance/1099-iris") &&
        (r.body as Record<string, unknown> | undefined)?.preview === false,
    )!;
    expect(irisReq.body).toEqual({
      company: "US01",
      format: "csv",
      tax_year: new Date().getFullYear(),
      preview: false,
    });
    expect(JSON.stringify(irisReq.body)).not.toContain("Omaha");
    expect(JSON.stringify(irisReq.body)).not.toContain("12-3456789");
    await waitFor(() => {
      expect(document.body.textContent).toContain("V-LANDLORD-9");
    });
  });

  it("a farm's Books open on cash basis and its import opens on PcMars; two-step PcMars migration, Company Tax Info & Opening Balances", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      if (String(input).endsWith("/books/op/books.accounts.list")) return farmAccounts();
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

    // A farm's import opens on PcMars, its first source; dry-run -> commit
    expect(within(modal).getByTestId("books-import-tab-pcmars")).toHaveAttribute("aria-selected", "true");
    expect(within(modal).getAllByRole("tab").map((t) => t.textContent)).toEqual([
      "PcMars",
      "QuickBooks",
    ]);
    const pcInput = within(modal).getByTestId("books-pcmars-file-input") as HTMLInputElement;
    const pcCsv = "Date,Account,Description,Amount,Enterprise\n2026-04-01,5110,Seed Corn,-5000.00,Corn\n";
    const pcFile = new File([pcCsv], "callahan-pcmars.csv", { type: "text/csv" });
    Object.defineProperty(pcFile, "text", { value: async () => pcCsv });
    fireEvent.change(pcInput, { target: { files: [pcFile] } });

    await waitFor(() => {
      expect(screen.getByTestId("books-qb-dry-run-summary")).toHaveTextContent("Ready to import");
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
    fireEvent.click(await within(obModal).findByTestId("opening-auto-balance-btn"));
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

  it("checkbook reads plain descriptions, with quick entry, void and reverse, more rows on request, paper reconcile, and tax lines on accounts", async () => {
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
      const reg = screen.getByTestId("checkbook-register-table");
      expect(reg).toHaveTextContent("Frontier Co-op");
      expect(reg).toHaveTextContent("Spring Seed Bill");
    });
    expect(screen.getByTestId("checkbook-register-table")).not.toHaveTextContent("V-COOP::BILL-CRO-2000");

    // Load More fetches offset=1
    fireEvent.click(screen.getByTestId("checkbook-load-more-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("checkbook-register-table")).toHaveTextContent("Grain Elevator Deposit");
    });

    // Overflow Void opens confirmation modal, then calls books.checks.void on confirm
    const chkRow = screen.getByText(/Frontier Co-op/i).closest("tr")!;
    fireEvent.click(within(chkRow).getByRole("button", { name: /^Actions for /i }));
    fireEvent.click(screen.getByTestId("checkbook-void-btn-JE-CHK-10"));
    expect(requests.some((r) => r.path.endsWith("/books/op/books.checks.void"))).toBe(false);
    fireEvent.click(await screen.findByTestId("void-confirm-submit-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.checks.void"))).toBe(true);
    });

    // Keyboard Quick-Entry Row requires explicit category before posting
    expect(screen.getByTestId("quick-entry-category")).toHaveValue("");
    expect(screen.getByTestId("quick-entry-submit-btn")).toBeDisabled();
    fireEvent.change(screen.getByTestId("quick-entry-payee"), { target: { value: "County Tire" } });
    fireEvent.change(screen.getByTestId("quick-entry-category"), { target: { value: "6400" } });
    fireEvent.change(screen.getByTestId("quick-entry-payment"), { target: { value: "275.00" } });
    fireEvent.click(screen.getByTestId("quick-entry-submit-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.journal.post"))).toBe(true);
    });
    expect(requests.some((r) => r.path.endsWith("/books/op/books.checks.write"))).toBe(false);

    // Entering an explicit Check # posts via books.checks.write with that check number
    fireEvent.change(screen.getByTestId("quick-entry-ref"), { target: { value: "1011" } });
    fireEvent.change(screen.getByTestId("quick-entry-payee"), { target: { value: "County Tire Check" } });
    fireEvent.change(screen.getByTestId("quick-entry-category"), { target: { value: "6400" } });
    fireEvent.change(screen.getByTestId("quick-entry-payment"), { target: { value: "150.00" } });
    fireEvent.click(screen.getByTestId("quick-entry-submit-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.checks.write"))).toBe(true);
    });

    expect(requests.find(r => r.path.endsWith("/books/op/books.checks.write"))?.body)
      .toMatchObject({ issue_method: "handwritten", check_number: "1011" });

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
      expect(requests.find((r) => r.path.endsWith("/books/op/books.reconcile.paper_complete"))?.body)
        .toMatchObject({ utc_offset_minutes: -new Date().getTimezoneOffset() || 0 });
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
      company: "US01",
      code: "6400",
      tax_line_hint: "Schedule F Line 19",
    });
  });

  it("deposits post, estimates become sales orders, farm screens stay uncluttered, herd and loan history show, enterprise P&L shows quantities, and receipts preview", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      if (String(input).endsWith("/books/op/books.accounts.list")) return farmAccounts();
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/books/op/books.service.jobs.list")) return jsonResp({ ok: true, data: [] });
      if (url.pathname.endsWith("/books/op/books.estimates.list")) {
        return jsonResp({
          ok: true,
          data: {
            estimates: [
              {
                estimate_id: "EST-99",
                date: "2026-05-01",
                valid_until: "2027-06-01",
                customer_id: "CUST-1",
                customer_name: "Cargill Grain",
                total: "4500.00",
                estimated_tax: "0.00",
                status: "open",
                lines: [{ part_id: "CORN-NO2", description: "No. 2 Corn", quantity: "1000", unit_price: "4.50" }],
              },
              {
                estimate_id: "EST-EXP",
                date: "2026-05-01",
                valid_until: "2026-06-01",
                customer_id: "CUST-1",
                customer_name: "Cargill Grain",
                total: "1200.00",
                estimated_tax: "0.00",
                status: "open",
                lines: [{ part_id: "CORN-NO2", description: "No. 2 Corn", quantity: "300", unit_price: "4.00" }],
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

    // 1. A customer deposit is held in Customer Deposits (2400) until it is earned
    const depView = renderLiveView(
      "callahan-farm",
      "ag_farm",
      <CustomerDepositModal open={true} onClose={() => {}} />,
    );
    fireEvent.change(screen.getByLabelText(/Customer Name/i), { target: { value: "Cargill" } });
    await waitFor(() => expect(screen.getByLabelText("Deposit into")).toHaveValue("1100"));
    fireEvent.click(screen.getByRole("button", { name: /^Record deposit$/i }));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.deposits.record"))).toBe(true);
    });
    expect(requests.find((r) => r.path.endsWith("/books/op/books.deposits.record"))?.body).toMatchObject({
      deferred_revenue_account: "2400",
      description: expect.any(String),
    });
    depView.unmount();

    // 2. QuickBooksImportModal multi-file upload uses format: "auto"; a general company is offered QuickBooks alone
    const qbView = renderLiveView(
      "midwest-mfg",
      "smb_general",
      <QuickBooksImportModal open={true} onClose={() => {}} />,
    );
    expect(screen.queryByTestId("books-import-tab-pcmars")).toBeNull();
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
    fireEvent.click(await screen.findByTestId("tab-money-in-invoices"));
    const convertSoBtn = await screen.findByTestId("convert-est-so-EST-99");
    expect(screen.getByTestId("convert-est-so-EST-EXP")).toBeDisabled();
    fireEvent.click(convertSoBtn);
    await waitFor(() => {
      expect(
        requests.some(
          (r) =>
            r.path.endsWith("/ops/estimates/EST-99/convert-to-sales-order") && r.method === "POST",
        ),
      ).toBe(true);
    });
    fireEvent.click(screen.getByTestId("tab-money-in-farm"));
    fireEvent.click(screen.getByTestId("farm-tab-crop-share"));
    await waitFor(() => {
      expect(screen.getByTestId("crop-share-exempt-badge-CSL-1")).toHaveTextContent("No 1099-MISC");
    });
    miView.unmount();

    // 4. MoneyOutView on ag_farm hides POs & Landed Cost and warns when payer EIN is missing on 1099 tab
    const moView = renderLiveView("callahan-farm", "ag_farm", <MoneyOutView />);
    expect(screen.queryByTestId("tab-pos-landed-cost")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("tab-1099-summary"));
    await waitFor(() => {
      expect(screen.getByTestId("iris-missing-ein-warning")).toBeInTheDocument();
    });
    moView.unmount();

    // 5. A farm's assets page has no sales tax, and shows the herd's head, its culls and loan history
    const alView = renderLiveView("callahan-farm", "ag_farm", <AssetsLoansTaxView />);
    expect(screen.queryByTestId("assets-tab-sales-tax")).not.toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByTestId("asset-head-count-HERD-ANGUS")).toHaveTextContent("71 of 85 head");
    });
    fireEvent.click(screen.getByTestId("asset-cull-history-btn-HERD-ANGUS"));
    expect(screen.getByTestId("asset-cull-history-HERD-ANGUS")).toHaveTextContent("14 head");
    fireEvent.click(screen.getByTestId("assets-tab-loans"));
    fireEvent.click(await screen.findByTestId("loan-history-btn-LOC-2026"));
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
      <ReceiptInboxPanel coaAccounts={[]} />,
    );
    const approveBtn = await screen.findByTestId("approve-receipt-btn-RCP-101");
    fireEvent.click(approveBtn);
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.attachments.read"))).toBe(true);
    });
    expect(screen.getByTestId("receipt-preview-pane")).toBeInTheDocument();
    expect(screen.getByTestId("receipt-ocr-status")).toHaveTextContent(
      "Enter the vendor and total from the receipt.",
    );
    expect(screen.getByLabelText(/Enterprise \/ Field/i)).toBeInTheDocument();
  });

  it("checkbook liability entry and opening balance, paper reconcile PDF, history and reopen, Form 943 with H-2A and reversal, account roles, defaults by kind of company, the 1099 EIN check, the estimate's plant, reports per acre, year lock and navigation hints", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      let parsedBody: unknown = undefined;
      if (typeof init?.body === "string" && init.body.length > 0) {
        parsedBody = JSON.parse(init.body);
      } else if (init?.body instanceof FormData) {
        parsedBody = { formData: true };
      }
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/books/op/books.accounts.list")) {
        return jsonResp({
          ok: true,
          data: [
            { code: "1100", name: "Operating Checking", account_type: "asset", role: "bank", balance: "42800.00", active: true },
            { code: "1500", name: "Farm Machinery & Equipment", account_type: "asset", role: "fixed_asset", balance: "85000.00", active: true },
            { code: "1510", name: "Barns & Grain Bins", account_type: "asset", role: "fixed_asset", balance: "40000.00", active: true },
            { code: "1520", name: "Breeding Livestock", account_type: "asset", role: "fixed_asset", balance: "32000.00", active: true },
            { code: "2050", name: "Farm Credit Card", account_type: "liability", role: "credit_card", balance: "1200.00", active: true },
            { code: "2510", name: "Operating LOC", account_type: "liability", role: "operating_loc", balance: "15000.00", active: true },
            { code: "4120", name: "Grain & Crop Sales", account_type: "revenue", role: "revenue", balance: "120000.00", active: true },
            { code: "6170", name: "Fertilizers & Lime", account_type: "expense", role: "expense", balance: "18000.00", active: true },
            { code: "6280", name: "Farm Supplies", account_type: "expense", role: "expense", balance: "4200.00", active: true },
            { code: "6550", name: "Interest Expense", account_type: "expense", role: "custom_legacy_role", balance: "1100.00", active: true },
          ],
        });
      }
      if (url.pathname.endsWith("/finance/journal")) {
        return jsonResp({
          ok: true,
          data: {
            account: "1100",
            opening_balance: "42800.00",
            closing_balance: "45100.00",
            total: 1,
            entries: [
              {
                id: "AP-PAY-PAY-BILL-CRO-2000",
                date: "2026-12-13",
                reference: "CHK-1042",
                description: "V-COOP::BILL-CRO-2000",
                display_description: "Prairie Co-op — Seed & Fertilizer",
                account_delta: "-1250.00",
                running_balance: "45100.00",
                is_reversed: false,
                lines: [
                  { account: "6170", account_name: "Fertilizers & Lime", debit: "1250.00", credit: "0.00", memo: "Fertilizer" },
                  { account: "1100", account_name: "Operating Checking", debit: "0.00", credit: "1250.00", memo: "Check" },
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
            statement_date: "2026-12-13",
            opening_cleared_balance: "42800.00",
            ending_balance: "41550.00",
            cleared_entries_total: "-1250.00",
            cleared_balance: "41550.00",
            difference: "0.00",
            books_balance: "41550.00",
            cleared_entry_ids: ["JE-1"],
            uncleared_entries: [],
            all_entries: [
              {
                journal_entry_id: "JE-1",
                date: "2026-12-13",
                reference: "CHK-1042",
                description: "V-COOP::BILL-CRO-2000",
                display_description: "Prairie Co-op Bill Payment",
                amount: "-1250.00",
                cleared: true,
              },
            ],
            is_balanced: true,
            is_completed: false,
            status: "ready",
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.reconcile.paper_history")) {
        return jsonResp({
          ok: true,
          data: [
            {
              reconciliation_id: "oct-checking",
              source: "bank_feed",
              account_code: "1100",
              account_name: "Operating Checking",
              statement_date: "2026-10-31",
              opening_cleared_balance: "39500.00",
              ending_balance: "40000.00",
              cleared_balance: "40000.00",
              cleared_count: 1,
              cleared_entry_ids: ["JE-Oct"],
              status: "completed",
              completed_by: "jerry",
              completed_at: "2026-11-01T12:00:00Z",
            },
            {
              source: "paper",
              reconciliation_id: "PAPER-1100-20261130",
              account_code: "1100",
              account_name: "Operating Checking",
              statement_date: "2026-11-30",
              opening_cleared_balance: "40000.00",
              ending_balance: "42800.00",
              cleared_balance: "42800.00",
              cleared_count: 14,
              cleared_entry_ids: ["JE-0"],
              status: "completed",
              completed_by: "jerry",
              completed_at: "2026-12-02T02:15:00Z",
              completed_on: "2026-12-01",
            },
          ],
        });
      }
      if (url.pathname.endsWith("/docs/bank-reconciliation")) {
        return new Response(new Uint8Array([37, 80, 68, 70]), {
          status: 200,
          headers: {
            "Content-Type": "application/pdf",
            "Content-Disposition": 'attachment; filename="recon-1100.pdf"',
          },
        });
      }
      if (url.pathname.endsWith("/finance/payroll-filing-summary")) {
        return jsonResp({
          ok: true,
          data: {
            year: 2026,
            form_941: { batch_count: 0 },
            form_943: { batch_count: 1, h2a_exempt_wages: "4000.00" },
            totals: {
              batch_count: 1,
              gross_wages: "14800.00",
              fica_subject_wages: "10800.00",
              h2a_exempt_wages: "4000.00",
              employer_taxes: "826.20",
              employee_withholdings: "2200.00",
              net_pay: "12600.00",
            },
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.payroll.list")) {
        return jsonResp({
          ok: true,
          data: [
            {
              batch_id: "PR-2026-H2A",
              provider_name: "Gusto",
              payroll_form: "943",
              payroll_journal_id: "JE-PR-943-1",
              total_gross_wages: "14800.00",
              total_h2a_exempt_wages: "4000.00",
              total_net_pay: "12600.00",
            },
          ],
        });
      }
      if (url.pathname.endsWith("/books/op/books.ag.ccc_loan.list")) {
        return jsonResp({
          ok: true,
          data: [
            {
              loan_id: "CCC-77-1",
              date: "2026-11-01",
              maturity_date: "2027-08-01",
              commodity: "corn",
              crop_year: 2026,
              pledged_bushels: "10000",
              loan_rate_per_bushel: "2.20",
              principal_amount: "22000.00",
              remaining_principal: "0.00",
              apr_percent: "5.25",
              tax_election: "section77_income",
              credit_account: "4135",
              origination_journal_id: "JE-CCC-1",
              total_marketing_loan_gain: "0.00",
              notes: "",
              status: "active",
            },
          ],
        });
      }
      if (url.pathname.endsWith("/books/op/books.ag.grain.bins.list")) {
        return jsonResp({
          ok: true,
          data: [
            {
              bin_id: "BIN-NORTH-1",
              commodity: "corn",
              crop_year: 2026,
              total_deposited_bushels: "12000",
              total_sold_bushels: "2000",
              on_hand_bushels: "10000",
              weighted_moisture_pct: "14.8",
            },
          ],
        });
      }
      if (url.pathname.endsWith("/books/op/books.ag.grain.contracts.list")) {
        return jsonResp({
          ok: true,
          data: [
            {
              contract_id: "CTR-DEF-2026",
              buyer_name: "Cargill",
              commodity: "corn",
              crop_year: 2026,
              contract_kind: "deferred_payment_sec453",
              contracted_bushels: "5000",
              delivered_bushels: "5000",
              remaining_bushels: "0",
              cash_price: "4.50",
              delivery_start: "2026-10-01",
              delivery_end: "2026-12-01",
              deferred_payment_date: "2027-01-15",
              notes: "",
              status: "open",
            },
          ],
        });
      }
      if (
        url.pathname.endsWith("/books/op/books.ag.crop_share.list") ||
        url.pathname.endsWith("/books/op/books.ag.crop_share.leases.list")
      ) {
        return jsonResp({
          ok: true,
          data: [
            {
              lease_id: "CSL-R3",
              landlord_name: "Miller Family Trust",
              field_tract: "North 160",
              acres: "160",
              operator_share_pct: "50",
              landlord_share_pct: "50",
              share_inputs: true,
              tax_reporting_form: "Form 4835",
            },
          ],
        });
      }
      if (url.pathname.endsWith("/books/op/books.1099.summary")) {
        return jsonResp({
          ok: true,
          data: {
            nec_vendors: [
              { vendor_id: "V-1", legal_name: "Bob Custom Harvesting", tin_or_ein: "12-3456789", w9_on_file: true, reportable_amount: "4500.00", box_label: "1099-NEC Box 1" },
              { vendor_id: "V-2", legal_name: "Missing W9 Welder", tin_or_ein: "", w9_on_file: false, reportable_amount: "900.00", box_label: "1099-NEC Box 1" },
            ],
            misc_rent_vendors: [],
            below_threshold_vendors: [
              { vendor_id: "V-LOW", legal_name: "Small Repair Shop", w9_on_file: true, reportable_amount: "420.00", excluded_card_or_pse_amount: "650.00" },
            ],
            excluded_corporate_vendors: [
              { vendor_id: "V-CORP", legal_name: "Prairie Seed Corp", entity_type: "c_corp", reportable_amount: "18500.00", exclusion_reason: "C-Corp exempt" },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.company.branding")) {
        return jsonResp({ ok: true, data: { legal_name: "Callahan Farms LLC", tax_id: "" } });
      }
      if (url.pathname.endsWith("/finance/1099-iris")) {
        return jsonResp({
          ok: true,
          data: {
            format: "csv",
            tax_year: 2026,
            payer_legal_name: "Callahan Farms LLC",
            payer_tin: "",
            nec_count: 2,
            misc_count: 0,
            total_1099_nec: "5400.00",
            total_1099_misc_rent: "0.00",
            missing_w9_vendor_ids: ["V-2"],
            rows: [],
            content: "",
            csv_content: "",
            xml_content: "",
          },
        });
      }
      if (url.pathname.endsWith("/master/plants")) {
        return jsonResp({ ok: true, data: { items: [{ id: "P200", version: 1, archived: false, data: { id: "P200" } }], total: 1 } });
      }
      if (url.pathname.endsWith("/master/companies")) {
        return jsonResp({ ok: true, data: { items: [{ id: "FARM01", version: 1, archived: false, data: { currency: "CAD" } }], total: 1 } });
      }
      if (url.pathname.endsWith("/master/quotes")) {
        return jsonResp({ ok: true, data: { items: [{ id: "EST-R3", version: 2, archived: false, data: { id: "EST-R3", status: "sent" } }], total: 1 } });
      }
      if (url.pathname.endsWith("/books/op/books.service.jobs.list")) return jsonResp({ ok: true, data: [] });
      if (url.pathname.endsWith("/books/op/books.estimates.list")) {
        return jsonResp({
          ok: true,
          data: [
            {
              estimate_id: "EST-R3",
              customer_id: "CUST-1",
              customer_name: "Valley Grain",
              date: "2026-12-10",
              valid_until: "2027-01-10",
              total: "6500.00",
              status: "open",
              lines: [{ part_id: "CORN-BU", description: "Shelled Corn", quantity: "1000", unit_price: "6.50" }],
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
                dimension_value: "Row Crops — Corn",
                total_revenue: "83000.00",
                total_cogs: "35000.00",
                gross_margin: "48000.00",
                total_operating_expenses: "12000.00",
                net_income: "36000.00",
                physical_qty: "18000",
                physical_unit: "bu",
                avg_price_per_unit: "4.61",
                acres: "160",
                revenue_per_acre: "518.75",
                net_per_acre: "225.00",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.ag.enterprise_acres.list")) {
        return jsonResp({ ok: true, data: [{ enterprise: "Row Crops — Corn", acres: "160", updated_at: "2026-12-13" }] });
      }
      if (url.pathname.endsWith("/books/op/books.ag.enterprise_acres.set")) {
        return jsonResp({ ok: true, data: { enterprise: "Row Crops — Corn", acres: "200", updated_at: "2026-12-13" } });
      }
      if (url.pathname.endsWith("/books/op/books.periods.list_closed")) {
        return jsonResp({ ok: true, data: ["2025-11", "2025-12"] });
      }
      if (url.pathname.endsWith("/books/op/books.periods.lock_year")) {
        return jsonResp({
          ok: true,
          data: {
            year: new Date().getFullYear() - 1,
            locked_periods: ["2025-01"],
            already_closed_periods: ["2025-11", "2025-12"],
            closed_periods: ["2025-01", "2025-11", "2025-12"],
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    // 1. Checkbook Register: Opening Balance KPI ($42,800), no raw ID in table, Liability (2050) quick-entry uses books.journal.post
    const bankView = renderLiveView("callahan-farm", "ag_farm", <BankingReconView />);
    await waitFor(() => {
      expect(screen.getByTestId("checkbook-opening-balance")).toHaveTextContent("$42,800.00");
    });
    const regTable = screen.getByTestId("checkbook-register-table");
    expect(regTable.textContent).toContain("Prairie Co-op");
    expect(regTable.textContent).toContain("Seed & Fertilizer");
    expect(regTable.textContent).not.toContain("AP-PAY-PAY-BILL-CRO-2000");

    // Switch to Credit Card 2050 and post quick-entry charge -> MUST call books.journal.post (NOT books.checks.write!)
    fireEvent.change(screen.getByTestId("banking-account-select"), { target: { value: "2050" } });
    fireEvent.change(screen.getByTestId("quick-entry-payee"), { target: { value: "Tractor Supply Parts" } });
    fireEvent.change(screen.getByTestId("quick-entry-category"), { target: { value: "6280" } });
    fireEvent.change(screen.getByTestId("quick-entry-payment"), { target: { value: "189.50" } });
    fireEvent.click(screen.getByTestId("quick-entry-submit-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.journal.post"))).toBe(true);
    });
    expect(requests.some((r) => r.path.endsWith("/books/op/books.checks.write"))).toBe(false);
    bankView.unmount();

    // 2. Reconciling reads entries like the register, prints the reconciliation, and reopens a past one
    const paperView = renderLiveView(
      "callahan-farm",
      "ag_farm",
      <PaperReconcilePanel accountCode="1100" accountName="Operating Checking" />,
    );
    await waitFor(() => {
      expect(screen.getByTestId("paper-reconcile-panel")).toHaveTextContent("Prairie Co-op Bill Payment");
      expect(screen.getByTestId("paper-reconcile-history-card")).toHaveTextContent(/Nov 30, 2026.*jerry/);
      expect(screen.getByTestId("paper-reconcile-history-card")).toHaveTextContent("Dec 1, 2026");
      expect(screen.getByTestId("paper-reconcile-history-card")).not.toHaveTextContent("Dec 2, 2026");
    });
    fireEvent.click(screen.getByTestId("paper-reconcile-pdf-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/docs/bank-reconciliation"))).toBe(true);
    });
    fireEvent.click(screen.getByTestId("paper-recon-reopen-PAPER-1100-20261130"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.reconcile.paper_reopen"))).toBe(true);
    });
    const feedRow = within(screen.getByTestId("paper-recon-history-oct-checking"));
    expect(feedRow.getByText("Bank feed")).toBeVisible();
    fireEvent.click(feedRow.getByRole("button", { name: "PDF" }));
    await waitFor(() => {
      expect(requests.filter((r) => r.path.endsWith("/docs/bank-reconciliation")).at(-1)?.body)
        .toMatchObject({ statement_date: "2026-10-31", statement_ending_balance: "40000.00", reconciliation_id: "oct-checking" });
    });
    fireEvent.click(feedRow.getByRole("button", { name: "Reopen" }));
    await waitFor(() => {
      expect(requests.find((r) => r.path.endsWith("/books/op/books.reconcile.reopen"))?.body)
        .toMatchObject({ reconciliation_id: "oct-checking" });
    });
    paperView.unmount();

    // 3. The year's Form 943 totals with H-2A wages, a posted payroll reversed, and the asset account by category
    const assetsView = renderLiveView("callahan-farm", "ag_farm", <AssetsLoansTaxView />);
    fireEvent.click(await screen.findByTestId("assets-tab-payroll"));
    await waitFor(() => {
      expect(screen.getByTestId("payroll-summary-gross")).toHaveTextContent("$14,800.00");
      expect(screen.getByTestId("payroll-summary-h2a")).toHaveTextContent("$4,000.00");
      expect(screen.getByTestId("payroll-summary-net")).toHaveTextContent("$12,600.00");
      expect(screen.getByTestId("payroll-batches-register")).toHaveTextContent("PR-2026-H2A");
    });
    fireEvent.click(screen.getByTestId("payroll-import-btn"));
    fireEvent.change(await screen.findByTestId("payroll-h2a-exempt-input"), { target: { value: "4000.00" } });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    fireEvent.click(screen.getByTestId("payroll-reverse-btn-PR-2026-H2A"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.journal.reverse"))).toBe(true);
    });
    assetsView.unmount();

    const assetModal = renderLiveView(
      "callahan-farm",
      "ag_farm",
      <RegisterFixedAssetModal open={true} onClose={() => {}} existingAssets={[]} isAgFarm={true} />,
    );
    await waitFor(() => {
      expect((screen.getByLabelText(/Fixed Asset GL Account/i) as HTMLInputElement).value).toBe("1500");
    });
    fireEvent.change(screen.getByLabelText(/Asset Category/i), { target: { value: "livestock" } });
    await waitFor(() => {
      expect((screen.getByLabelText(/Fixed Asset GL Account/i) as HTMLInputElement).value).toBe("1520");
    });
    assetModal.unmount();

    // 4. CoA Roles match Rust AccountRole + fallback option preserves unknown roles
    expect(ACCOUNT_ROLE_OPTIONS.some((o) => o.value === "contra_asset")).toBe(true);
    expect(ACCOUNT_ROLE_OPTIONS.some((o) => o.value === "tax_payable")).toBe(true);
    expect(ACCOUNT_ROLE_OPTIONS.some((o) => o.value === "accum_depreciation")).toBe(false);
    expect(ACCOUNT_ROLE_OPTIONS.some((o) => o.value === "sales_tax_payable")).toBe(false);
    const coaView = renderLiveView(
      "callahan-farm",
      "ag_farm",
      <ChartOfAccountsPanel onViewRegister={() => {}} />,
    );
    const editBtn = await screen.findByTestId("coa-edit-meta-btn-6550");
    fireEvent.click(editBtn);
    const roleSelect = screen.getByLabelText(/Account Role/i) as HTMLSelectElement;
    expect(roleSelect.value).toBe("custom_legacy_role");
    coaView.unmount();

    // 5. InvoiceModals dynamic GL 4120, hidden 50-state tax on ag_farm, wires deposit_credit_applied + deferred_revenue_account
    const invModal = renderLiveView(
      "callahan-farm",
      "ag_farm",
      <CreateInvoiceModal open={true} onClose={() => {}} />,
    );
    await waitFor(() => {
      expect((screen.getByLabelText(/^Revenue account$/i) as HTMLInputElement).value).toBe("4120");
    });
    expect(screen.queryByTestId("invoice-ship-to-tax-section")).not.toBeInTheDocument();
    fireEvent.change(screen.getByLabelText(/Customer Name/i), { target: { value: "Valley Grain Elevator" } });
    fireEvent.change(screen.getByLabelText(/^Description$/i), { target: { value: "Corn Sales" } });
    fireEvent.change(screen.getByLabelText(/Unit Price/i), { target: { value: "500.00" } });
    fireEvent.change(screen.getByLabelText(/Apply Deposit Credit/i), { target: { value: "100.00" } });
    fireEvent.click(screen.getByTestId("submit-create-invoice-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.invoices.create"))).toBe(true);
    });
    const invReq = requests.find((r) => r.path.endsWith("/books/op/books.invoices.create"))!;
    expect(invReq.body).toMatchObject({
      revenue_account: "4120",
      deposit_credit_applied: "100.00",
      deferred_revenue_account: "2400",
    });
    invModal.unmount();

    // VendorBillCheckModals hides GR/IR 2110 on ag_farm and defaults to 6280
    const billModal = renderLiveView(
      "callahan-farm",
      "ag_farm",
      <NewVendorBillModal
        open={true}
        onClose={() => {}}
        coaAccounts={[{ code: "6280", name: "Farm Supplies" }]}
        defaultPayeePlaceholder="Prairie Co-op"
      />,
    );
    expect(screen.queryByLabelText(/Goods received/i)).not.toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: "GL Account" })).toHaveValue("6280 — Farm Supplies");
    billModal.unmount();

    // 6. MoneyOutView 1099-IRIS fail-closed EIN disables CSV & XML + renders below-threshold/excluded/W-9 badges
    const moView = renderLiveView("callahan-farm", "ag_farm", <MoneyOutView />);
    fireEvent.click(screen.getByTestId("tab-1099-summary"));
    await waitFor(() => {
      expect(screen.getByTestId("download-1099-iris-csv-btn")).toBeDisabled();
      expect(screen.getByTestId("download-1099-iris-xml-btn")).toBeDisabled();
      expect(screen.getByTestId("w9-status-V-1")).toHaveTextContent("W-9 on file");
      expect(screen.getByTestId("w9-status-V-2")).toHaveTextContent("Missing W-9");
      expect(screen.getByTestId("1099-below-threshold-table")).toHaveTextContent("Small Repair Shop");
      expect(screen.getByTestId("1099-excluded-corporate-table")).toHaveTextContent("Prairie Seed Corp");
    });
    moView.unmount();

    // MoneyInView: Estimate -> Sales Order uses real plant P200 & CAD currency + marks Converted; Farm Registers IRC §77 Active + Bin Haul + Deferred Payment
    const miView = renderLiveView(
      "callahan-farm",
      "ag_farm",
      <MoneyInView offlineSync={makeMockOfflineSync()} />,
    );
    fireEvent.click(await screen.findByTestId("tab-money-in-invoices"));
    const estBtn = await screen.findByTestId("convert-est-so-EST-R3");
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/master/plants"))).toBe(true);
    });
    fireEvent.click(estBtn);
    await waitFor(() => {
      expect(
        requests.some(
          (r) =>
            r.path.endsWith("/ops/estimates/EST-R3/convert-to-sales-order") && r.method === "POST",
        ),
      ).toBe(true);
    });
    const soReq = requests.find(
      (r) =>
        r.path.endsWith("/ops/estimates/EST-R3/convert-to-sales-order") && r.method === "POST",
    )!;
    expect(soReq.body).toMatchObject({ plant: "P200", currency: "CAD", company: "FARM01" });
    await waitFor(() => {
      expect(screen.getByTestId("estimate-status-EST-R3")).toHaveTextContent("Converted");
    });

    fireEvent.click(screen.getByTestId("tab-money-in-farm"));
    fireEvent.click(screen.getByTestId("farm-tab-ccc"));
    await waitFor(() => {
      expect(screen.getByTestId("settle-ccc-CCC-77-1")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("farm-tab-bins"));
    await waitFor(() => {
      expect(screen.getByTestId("haul-from-bin-BIN-NORTH-1")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("farm-tab-contracts"));
    await waitFor(() => {
      expect(screen.getByTestId("record-deferred-payment-CTR-DEF-2026")).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId("farm-tab-crop-share"));
    fireEvent.click(await screen.findByTestId("record-crop-split-CSL-R3"));
    expect((screen.getByTestId("crop-share-operator-account") as HTMLInputElement).value).toBe("4120");
    miView.unmount();

    // 7. ReportsCpaView: live nav hints, Export CSV/Print, Acres + $/Acre, Closed Periods + Lock Prior Tax Year + Restore Backup confirmation modal
    const repView = renderLiveView("callahan-farm", "ag_farm", <ReportsCpaView />);
    fireEvent.click(screen.getByTestId("tab-pnl"));
    expect(screen.getByTestId("pnl-export-csv-btn")).toBeInTheDocument();
    expect(screen.getByTestId("pnl-print-btn")).toBeInTheDocument();

    emitNavHints({ "bomcad.books.reportsTab": "dimension" });
    await waitFor(() => {
      expect(screen.getByTestId("dimension-pnl-statement")).toHaveTextContent("Profit and loss by enterprise");
      expect(screen.getByTestId("enterprise-per-acre-Row Crops — Corn")).toHaveTextContent("$225.00/ac");
    });
    fireEvent.click(screen.getByTestId("enterprise-acres-btn-Row Crops — Corn"));
    fireEvent.change(screen.getByTestId("enterprise-acres-input-Row Crops — Corn"), { target: { value: "200" } });
    fireEvent.click(screen.getByTestId("enterprise-acres-save-Row Crops — Corn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.ag.enterprise_acres.set"))).toBe(true);
    });

    emitNavHints({ "bomcad.books.reportsTab": "OB52" });
    await waitFor(() => {
      expect(screen.getByTestId("closed-periods-list")).toHaveTextContent("2025-12");
    });
    fireEvent.click(screen.getByTestId("lock-prior-tax-year-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.periods.lock_year"))).toBe(true);
    });

    expect(screen.queryByTestId("restore-backup-file-input")).not.toBeInTheDocument();
    repView.unmount();

    // BooksOverviewView reacts live to bomcad.books.openQuickBooksImport; a farm's import opens on PcMars
    renderLiveView("callahan-farm", "ag_farm", <BooksOverviewView offlineQueuedCount={0} />);
    emitNavHints({ "bomcad.books.openQuickBooksImport": "1" });
    await waitFor(() => {
      expect(screen.getByTestId("books-pcmars-file-input")).toBeInTheDocument();
    });
  });

  it("check stock and batch printing, Schedule F with Form 4797, current loan liability, negative net income, receipt payment sources, and 150% DB MACRS", async () => {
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
              { code: "1100", name: "Operating Checking", account_type: "Asset", role: "bank", balance: "54000.00", active: true },
              { code: "2100", name: "Accounts Payable", account_type: "Liability", role: "payable", balance: "0.00", active: true },
              { code: "2510", name: "Operating Line of Credit", account_type: "Liability", role: "operating_loc", balance: "25000.00", active: true },
              { code: "3000", name: "Owner Capital", account_type: "Equity", role: "equity", balance: "100000.00", active: true },
              { code: "6280", name: "Machinery Repairs", account_type: "Expense", role: "expense", balance: "4200.00", active: true },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/finance/journal")) {
        return jsonResp({
          entries: [
            {
              id: "JE-CHK-901",
              date: "2026-04-10",
              reference: "1045",
              description: "Frontier Ag Co-op",
              is_reversed: false,
              total_debit: "1450.00",
              total_credit: "1450.00",
              account_delta: "-1450.00",
              running_balance: "54000.00",
              lines: [
                { account: "6280", account_name: "Machinery Repairs", debit: "1450.00", credit: "0.00", memo: "Planter chains" },
                { account: "1100", account_name: "Operating Checking", debit: "0.00", credit: "1450.00", memo: "Check #1045" },
              ],
            },
          ],
          total: 1,
          opening_balance: "55450.00",
          closing_balance: "54000.00",
        });
      }
      if (url.pathname.endsWith("/books/op/books.checks.list")) {
        return jsonResp({
          ok: true,
          data: {
            checks: [
              {
                check_id: "CHK-901",
                check_number: "1045",
                date: "2026-04-10",
                payee_name: "Frontier Ag Co-op",
                bank_account_code: "1100",
                total_amount: "1450.00",
                memo: "Planter chains",
                status: "issued",
                journal_entry_id: "JE-CHK-901",
                issue_method: "queued",
              },
              {
                check_id: "CHK-902",
                check_number: "1046",
                date: "2026-04-11",
                payee_name: "Boone County Vet Clinic",
                bank_account_code: "1100",
                total_amount: "680.00",
                memo: "Spring herd health",
                status: "issued",
                journal_entry_id: "JE-CHK-902",
                issue_method: "queued",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/checks/CHK-901/pdf") || url.pathname.endsWith("/docs/checks/batch")) {
        return new Response("%PDF-1.4\n%%EOF", {
          status: 200,
          headers: { "Content-Type": "application/pdf", "Content-Disposition": 'attachment; filename="checks.pdf"' },
        });
      }
      if (url.pathname.endsWith("/finance/schedule-f")) {
        return jsonResp({
          company: "FARM01",
          from: "2025-01-01",
          to: "2025-12-31",
          basis: "cash",
          currency: "USD",
          part_i_income: [
            {
              line: "2",
              label: "Sales of livestock, produce, grains, and other products you raised",
              irs_reference: "Schedule F Part I, Line 2",
              amount: "180000.00",
              accounts: [{ account_code: "4120", account_name: "Grain Sales", amount: "180000.00" }],
            },
          ],
          gross_farm_income_line_9: "180000.00",
          part_ii_expenses: [
            {
              line: "25",
              label: "Repairs and maintenance",
              irs_reference: "Schedule F Part II, Line 25",
              amount: "195000.00",
              accounts: [{ account_code: "6280", account_name: "Machinery Repairs", amount: "195000.00" }],
            },
          ],
          total_farm_expenses_line_33: "195000.00",
          net_farm_profit_line_34: "-15000.00",
          form_4797_part_i_iii: [
            {
              account_code: "4900",
              account_name: "Raised Breeding Livestock Sales",
              form_part: "Form 4797 Part I",
              tax_line_hint: "Sec. 1231 — Not Subject to SE Tax",
              net_amount: "22000.00",
            },
          ],
          form_4797_net_total: "22000.00",
          total_comprehensive_net_income: "7000.00",
        });
      }
      if (url.pathname.endsWith("/finance/statements")) {
        return jsonResp({
          income_statement: {
            account_balances: { "4120": "10000.00", "5100": "500.00", "6280": "14000.00", "6100": "200.00" },
            account_sections: { "4120": "revenue", "5100": "variance", "6280": "opex", "6100": "fx" },
            total_revenue: "10000.00",
            total_cogs: "0.00",
            gross_margin: "10000.00",
            total_variances: "500.00",
            total_opex: "14000.00",
            total_fx_gain_loss: "-200.00",
            net_income: "-4700.00",
          },
          balance_sheet: {
            assets: { "1100": "54000.00" },
            liabilities: { "2100": "3000.00", "2250": "0.00", "2500": "40000.00", "2510": "25000.00" },
            equity_accounts: { "3000": "10000.00" },
            total_assets: "54000.00",
            total_liabilities: "68000.00",
            current_period_net_income: "-4700.00",
            total_equity: "5300.00",
            is_balanced: true,
          },
          trial_balance: {
            lines: [
              { account: "1100", name: "Operating Checking", account_type: "Asset" },
              { account: "2100", name: "Accounts Payable", account_type: "Liability" },
              { account: "2250", name: "Tips Payable", account_type: "Liability" },
              { account: "2500", name: "Equipment Term Loan", account_type: "Liability" },
              { account: "2510", name: "Operating Line of Credit", account_type: "Liability" },
              { account: "3000", name: "Owner Capital", account_type: "Equity" },
              { account: "4120", name: "Grain Sales", account_type: "Revenue" },
              { account: "5100", name: "Purchase Price Variance", account_type: "Expense" },
              { account: "6100", name: "FX Translation Loss", account_type: "Expense" },
              { account: "6280", name: "Machinery Repairs", account_type: "Expense" },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/overview")) {
        return jsonResp({
          books: { checking_balance: "0.00", ar_open_total: "0.00", ap_open_total: "0.00", credit_card_balance: "0.00", ytd_net_income: "0.00", open_invoices_count: 0, open_bills_count: 0 },
        });
      }
      if (url.pathname.endsWith("/books/op/books.receipts.list")) {
        return jsonResp({
          ok: true,
          data: {
            receipts: [
              {
                receipt_id: "RCP-W1-1",
                attachment_id: "ATT-1",
                sha256: "abcdef1234567890",
                filename: "coop-diesel.jpg",
                mime_type: "image/jpeg",
                status: "needs_review",
                extracted: { extractor_mode: "local_vision_ocr", vendor: "Heartland Co-op", date: "2026-04-12", total: "820.00", confidence: "high", suggested_category: "6400" },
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
                asset_id: "FA-TRAC-1",
                name: "John Deere 8R 340",
                in_service_date: "2026-03-01",
                method: "macrs_7yr",
                declining_balance_pct: 150,
                cost_basis: "240000.00",
                accumulated_depreciation: "0.00",
                net_book_value: "240000.00",
                status: "Active",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.assets.register")) {
        return jsonResp({ ok: true, data: { asset_id: parsedBody?.asset_id ?? "FA-NEW" } });
      }
      if (url.pathname.endsWith("/books/op/books.fuel.list")) {
        return jsonResp({
          ok: true,
          data: {
            purchases: [
              { purchase_id: "FUEL-1", date: "2026-04-05", vendor_name: "Heartland Co-op", fuel_kind: "off_road_diesel", gallons: "450", total_cost: "1485.00" },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.reconcile.history")) {
        return jsonResp({ ok: true, data: [] });
      }
      return jsonResp({ ok: true, data: {} });
    });

    // 1. BankingReconView: Mercury checkbook, Check Stock & Batch Print Checks
    const bankView = renderLiveView("callahan-farm", "ag_farm", <BankingReconView />);
    expect(bankView.container.querySelector(".view-subtitle")).toBeNull();
    fireEvent.click(screen.getByTestId("tab-checks-batch-print"));
    await waitFor(() => {
      expect(screen.getByTestId("checks-batch-print-view")).toBeInTheDocument();
    });
    fireEvent.change(screen.getByTestId("batch-check-stock-select"), { target: { value: "preprinted" } });
    fireEvent.click(screen.getByTestId("batch-select-unprinted-btn"));
    fireEvent.click(screen.getByTestId("batch-print-checks-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/docs/checks/batch") && r.method === "POST")).toBe(true);
    });
    const batchReq = requests.find((r) => r.path.endsWith("/docs/checks/batch"))!;
    expect(batchReq.body).toMatchObject({
      check_ids: ["CHK-901", "CHK-902"],
      preprinted_stock: true,
      draw_form_guides: false,
    });
    fireEvent.click(screen.getByTestId("batch-print-single-CHK-901"));
    await waitFor(() => {
      expect(
        requests.some(
          (r) => r.path.endsWith("/books/checks/CHK-901/pdf") && r.search.includes("stock=preprinted"),
        ),
      ).toBe(true);
    });
    bankView.unmount();

    // 2. ReportsCpaView: Tax-Year Switcher, IRS Schedule F + Form 4797, 2510 Current Liab, 2250 stripped, negative Net Income red
    const repView = renderLiveView("callahan-farm", "ag_farm", <ReportsCpaView />);
    expect(repView.container.querySelector(".view-subtitle")).toBeNull();
    fireEvent.click(screen.getByTestId("tax-year-2025-btn"));
    fireEvent.click(screen.getByTestId("tab-schedule-f"));
    await waitFor(() => {
      expect(screen.getByTestId("schedule-f-statement")).toBeInTheDocument();
      expect(screen.getByTestId("schedule-f-net-profit")).toHaveTextContent("-$15,000.00");
      expect(screen.getByTestId("schedule-f-form-4797-section")).toBeInTheDocument();
      expect(screen.getByTestId("schedule-f-form-4797-total")).toHaveTextContent("$22,000.00");
    });
    expect(
      requests.some(
        (r) => r.path.endsWith("/finance/schedule-f") && r.search.includes("tax_year=2025"),
      ),
    ).toBe(true);
    // Negative Schedule F Net Profit must use money-neg, never money-pos
    const sfNetCell = screen.getByTestId("schedule-f-net-profit").querySelector(".money");
    expect(sfNetCell?.className).toContain("money-neg");

    // Balance Sheet classification & negative net income styling
    fireEvent.click(screen.getByRole("tab", { name: /Balance Sheet/i }));
    await waitFor(() => {
      expect(screen.getByTestId("bs-current-liab-2510")).toBeInTheDocument();
    });
    expect(screen.queryByTestId("bs-long-term-liab-2510")).toBeNull();
    expect(screen.queryByTestId("bs-current-liab-2250")).toBeNull();
    expect(screen.getByTestId("bs-current-period-net-income").className).toContain("money-neg");
    expect(screen.getByTestId("bs-current-period-net-income").className).not.toContain("money-pos");
    repView.unmount();

    // Receipts can only be paid from this farm’s accounts.
    const moView = renderLiveView("callahan-farm", "ag_farm", <MoneyOutView />);
    expect(moView.container.querySelector(".view-subtitle")).toBeNull();
    const approveBtn = await screen.findByTestId("approve-receipt-btn-RCP-W1-1");
    fireEvent.click(approveBtn);
    const paidFromSelect = await screen.findByTestId("receipt-paid-from-select");
    const optValues = Array.from(paidFromSelect.querySelectorAll("option")).map((o) => o.value);
    expect(optValues.sort()).toEqual(["1100", "2100", "2510", "3000"]);
    moView.unmount();

    // 4. Assets read in words, zero is never -$0.00, and a farm's new asset starts on 200% declining balance
    const assetsView = renderLiveView("callahan-farm", "ag_farm", <AssetsLoansTaxView />);
    expect(assetsView.container.querySelector(".view-subtitle")).toBeNull();
    await waitFor(() => {
      expect(screen.getByTestId("asset-macrs-label-FA-TRAC-1")).toHaveTextContent("7-yr MACRS (150% DB)");
      expect(screen.getByTestId("asset-accum-depr-FA-TRAC-1")).toHaveTextContent("$0.00");
      expect(screen.getByTestId("asset-accum-depr-FA-TRAC-1")).not.toHaveTextContent("-$0.00");
    });
    expect(assetsView.container.textContent).not.toContain("macrs_7yr");
    fireEvent.click(screen.getByTestId("assets-tab-fuel"));
    await waitFor(() => {
      expect(screen.getByTestId("fuel-kind-label-FUEL-1")).toHaveTextContent("Off-road diesel");
    });
    expect(assetsView.container.textContent).not.toContain("off_road_diesel");
    fireEvent.click(screen.getByTestId("assets-tab-assets"));

    fireEvent.click(screen.getByTestId("register-asset-btn"));
    const dbSelect = (await screen.findByTestId("asset-declining-balance-select")) as HTMLSelectElement;
    expect(dbSelect.value).toBe("200");
    fireEvent.change(screen.getByLabelText(/Asset Description/i), {
      target: { value: "Case IH Magnum 340" },
    });
    fireEvent.click(screen.getByTestId("submit-register-asset-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.assets.register"))).toBe(true);
    });
    const regReq = requests.find((r) => r.path.endsWith("/books/op/books.assets.register"))!;
    expect(regReq.body).toMatchObject({ method: "macrs7", declining_balance_pct: 200 });
    assetsView.unmount();

    // 6. Checkbook text and reference display helpers hide internal IDs and keep real payment refs
    expect(cleanCheckbookText("Principal repayment — LOAN-CRO-JD5100 (LPAY-CRO-001)")).toBe(
      "Principal repayment",
    );
    expect(cleanCheckbookText("1099-PATR cash patronage — Heartland Ag Co-op (PATR-CRO-001)")).toBe(
      "1099-PATR cash patronage — Heartland Ag Co-op",
    );
    expect(
      cleanCheckbookText("Net elevator settlement GTKT-CRO-001 (Grand Traverse Grain Elevator)"),
    ).toBe("Net elevator settlement (Grand Traverse Grain Elevator)");
    expect(cleanCheckbookText("Fuel purchase FUEL-CRO-001 (undyed_off_road_diesel, 420 gal)")).toBe(
      "Fuel purchase (off-road diesel, 420 gal)",
    );
    expect(cleanCheckbookText("Payment to Heartland Ag Co-op — Bill BILL-CRO-2000")).toBe(
      "Payment to Heartland Ag Co-op",
    );
    expect(formatCheckbookRef("CHK-1418")).toBe("CHK-1418");
    expect(formatCheckbookRef("1042")).toBe("1042");
    expect(formatCheckbookRef("ACH-GLHARVEST-901")).toBe("ACH-901");
    expect(formatCheckbookRef("LOAN-PAY:LPAY-CRO-001")).toBe("—");
    expect(formatCheckbookRef("PATR:PATR-CRO-001")).toBe("—");
    expect(formatCheckbookRef("GRAIN-TKT:GTKT-CRO-001")).toBe("—");
    expect(formatCheckbookRef("FUEL:FUEL-CRO-001")).toBe("—");
    expect(formatCheckbookRef("OPEN:CRO-2026-OPEN")).toBe("—");
    expect(
      cleanCheckbookMemo(
        "AP Payment PAY-BILL-CRO-2000 settling V-COOP::BILL-CRO-2000",
        "Payment to Heartland Ag Co-op",
      ),
    ).toBeUndefined();
    expect(
      cleanCheckbookMemo(
        "AR Receipt settling INV-CRO-1001",
        "Payment from Great Lakes Harvest Market",
      ),
    ).toBeUndefined();
    expect(
      cleanCheckbookMemo(
        "Opening farm checking, orchard land, tractor equipment, breeding herd",
        "Opening farm checking, orchard land, tractor equipment, breeding herd",
      ),
    ).toBeUndefined();
    expect(
      cleanCheckbookMemo(
        "Fresh-pressed sweet cider sales (240 gal @ $9.50/gal)",
        "Farmstand sweet cider cash deposit",
      ),
    ).toBe("Fresh-pressed sweet cider sales (240 gal @ $9.50/gal)");
    expect(
      splitCheckbookPayeeAndMemo(
        "Fuel purchase (off-road diesel, 420 gal) - Lakeshore Bulk Fuel Co.",
        undefined,
      ),
    ).toEqual({
      payee: "Lakeshore Bulk Fuel Co.",
      memo: "Fuel purchase (off-road diesel, 420 gal)",
    });
    expect(
      splitCheckbookPayeeAndMemo(
        "Net elevator settlement (Grand Traverse Grain Elevator)",
        "Gross grain sale — 1420 bu corn @ 4.65",
      ),
    ).toEqual({
      payee: "Grand Traverse Grain Elevator",
      memo: "Net elevator settlement · Gross grain sale — 1420 bu corn @ 4.65",
    });
    expect(
      splitCheckbookPayeeAndMemo("Principal repayment", "Interest expense", [
        "Combine & Machinery Term Loan",
        "Interest Expense",
      ]),
    ).toEqual({
      payee: "Combine & Machinery Term Loan",
      memo: "Principal repayment · Interest expense",
    });
  });

  it("Global Shell, Checkbook calibration, negative receipt splits, dynamic bank accounts, 1099 thresholds, MACRS formatting, and Schedule F navigation contracts", async () => {
    // 1. Topbar initials strip parentheticals and punctuation
    expect(getUserInitials("Jerry (Accountant)")).toBe("J");
    expect(getUserInitials("Austin (Planner)")).toBe("A");
    expect(getUserInitials("Shari (Sales)")).toBe("S");
    expect(getUserInitials("Kelly (Engineering)")).toBe("K");
    expect(getUserInitials("Quinn (Auditor)")).toBe("Q");
    expect(getUserInitials("Jerry Callahan (Accountant)")).toBe("JC");
    expect(getUserInitials(null, "john.doe@farm.test")).toBe("JD");

    // 2. MACRS enum formatting covers Rust PascalCase 150% DB, 200% DB, Mid-Month, and StraightLine variants
    expect(formatAssetMacrsLabel("Macrs5_150Db")).toBe("MACRS 5-Yr (150% DB)");
    expect(formatAssetMacrsLabel("Macrs7_150Db")).toBe("MACRS 7-Yr (150% DB)");
    expect(formatAssetMacrsLabel("Macrs15_150Db")).toBe("MACRS 15-Yr (150% DB)");
    expect(formatAssetMacrsLabel("Macrs7_200Db")).toBe("MACRS 7-Yr (200% DB)");
    expect(formatAssetMacrsLabel("Macrs27_5MidMonth")).toBe("27.5-yr Residential (Mid-Month)");
    expect(formatAssetMacrsLabel("StraightLine")).toBe("Straight-line");

    // 3. Cold-load prefers-color-scheme: dark detection and toast clearing on navigate
    delete document.documentElement.dataset.theme;
    const origMatchMedia = window.matchMedia;
    window.matchMedia = vi.fn().mockImplementation((q: string) => ({
      matches: q === "(prefers-color-scheme: dark)",
      media: q,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }));
    function ShellProbe() {
      const { theme, pushToast, navigate } = useAppState();
      return (
        <div>
          <span data-testid="probe-theme">{theme}</span>
          <button
            type="button"
            data-testid="probe-push-toast"
            onClick={() => pushToast({ tone: "ok", title: "Backup downloaded" })}
          >
            Toast
          </button>
          <button
            type="button"
            data-testid="probe-navigate"
            onClick={() => navigate("books.banking")}
          >
            Nav
          </button>
        </div>
      );
    }
    const shellQc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const shellView = render(
      <QueryClientProvider client={shellQc}>
        <AppStateProvider>
          <ShellProbe />
          <ToastStack />
        </AppStateProvider>
      </QueryClientProvider>,
    );
    expect(screen.getByTestId("probe-theme")).toHaveTextContent("dark");
    fireEvent.click(screen.getByTestId("probe-push-toast"));
    expect(screen.getByText("Backup downloaded")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("probe-navigate"));
    expect(screen.queryByText("Backup downloaded")).not.toBeInTheDocument();
    shellView.unmount();
    window.matchMedia = origMatchMedia;

    // 4. Sidebar Quality badge reflects live open NCRs + open CAPAs
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/quality/ncrs")) {
        return jsonResp({
          ok: true,
          data: {
            ncrs: [
              { ncr_id: "NCR-1", status: "open" },
              { ncr_id: "NCR-2", status: "quarantined" },
              { ncr_id: "NCR-3", status: "closed" },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/quality/capas")) {
        return jsonResp({
          ok: true,
          data: {
            capas: [
              { capa_id: "CA-1", status: "open" },
              { capa_id: "CA-2", status: "verified" },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.accounts.list")) {
        return jsonResp({
          ok: true,
          data: {
            accounts: [
              { code: "1100", name: "Prairie Farm Checking", role: "bank", account_type: "Asset", balance: "50000.00", active: true },
              { code: "2100", name: "Co-op Bills", role: "payable", account_type: "Liability", active: true },
              { code: "1125", name: "Grain Operating Checking", role: "bank", account_type: "Asset", balance: "12000.00", active: true },
              { code: "4120", name: "Grain Sales", role: "revenue", account_type: "Revenue", balance: "90000.00", active: true },
              { code: "6260", name: "Seeds & Plants", role: "expense", account_type: "Expense", balance: "24274.00", active: true },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/finance/journal")) {
        return jsonResp({
          ok: true,
          data: {
            account: "1100",
            opening_balance: "10000.00",
            closing_balance: "15000.00",
            total: 2,
            entries: [
              {
                id: "JE-2026-01",
                date: "2026-01-05",
                reference: "1050",
                description: "Prairie Seed Co-op",
                is_reversed: false,
                total_debit: "500.00",
                total_credit: "500.00",
                account_delta: "-500.00",
                running_balance: "15000.00",
                lines: [
                  { account: "6260", account_name: "Seeds & Plants", debit: "500.00", credit: "0.00", memo: "Seed" },
                  { account: "1100", account_name: "Prairie Farm Checking", debit: "0.00", credit: "500.00", memo: "Check" },
                ],
              },
              {
                id: "JE-2025-12",
                date: "2025-12-25",
                reference: "1049",
                description: "Year-End Elevator Settlement",
                is_reversed: false,
                total_debit: "5500.00",
                total_credit: "5500.00",
                account_delta: "5500.00",
                running_balance: "15500.00",
                lines: [
                  { account: "1100", account_name: "Prairie Farm Checking", debit: "5500.00", credit: "0.00", memo: "Grain" },
                  { account: "4120", account_name: "Grain Sales", debit: "0.00", credit: "5500.00", memo: "Grain" },
                ],
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.checks.list")) {
        return jsonResp({
          ok: true,
          data: {
            checks: [
              {
                check_id: "CHK-CAL-1",
                check_number: "1050",
                date: "2026-01-05",
                payee_name: "Prairie Seed Co-op",
                bank_account_code: "1100",
                total_amount: "500.00",
                memo: "Seed",
                status: "issued",
                issue_method: "queued",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/docs/checks/alignment-test") || url.pathname.endsWith("/docs/checks/batch")) {
        return new Response("%PDF-1.4\n%%EOF", {
          status: 200,
          headers: { "Content-Type": "application/pdf", "Content-Disposition": 'attachment; filename="check.pdf"' },
        });
      }
      if (url.pathname.endsWith("/books/op/books.receipts.list")) {
        return jsonResp({
          ok: true,
          data: {
            receipts: [
              {
                receipt_id: "RCP-COOP-1",
                attachment_id: "ATT-COOP-1",
                sha256: "1234567890abcdef",
                filename: "coop_receipt.jpg",
                mime_type: "image/jpeg",
                status: "needs_review",
                extracted: {
                  extractor_mode: "local_vision_ocr",
                  vendor: "Heartland Co-op",
                  date: "2026-04-10",
                  total: "24274.00",
                  confidence: "high",
                  suggested_category: "6260",
                },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.receipts.approve")) {
        return jsonResp({ ok: true, data: { approved: true } });
      }
      if (url.pathname.endsWith("/books/op/books.bills.list")) {
        return jsonResp({
          ok: true,
          data: {
            bills: [
              {
                bill_id: "BILL-SEED-1",
                vendor_name: "Heartland Co-op",
                date: "2026-04-01",
                due_date: "2026-05-01",
                amount: "24274.00",
                open_amount: "24274.00",
                status: "open",
                offset_account: "6260",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.1099.summary")) {
        return jsonResp({
          ok: true,
          data: {
            nec_vendors: [],
            misc_rent_vendors: [],
            below_threshold_vendors: [
              { vendor_id: "V-LOW", legal_name: "Local Welder", w9_on_file: true, reportable_amount: "950.00" },
            ],
            excluded_corporate_vendors: [],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.loans.list")) {
        return jsonResp({ ok: true, data: { loans: [] } });
      }
      if (url.pathname.endsWith("/books/op/books.assets.list")) {
        return jsonResp({
          ok: true,
          data: {
            assets: [
              {
                asset_id: "FA-5YR",
                name: "Grain Wagon",
                in_service_date: "2026-03-01",
                method: "Macrs5_150Db",
                cost_basis: "18000.00",
                accumulated_depreciation: "0.00",
                net_book_value: "18000.00",
                status: "Active",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/overview")) {
        return jsonResp({
          ok: true,
          data: { books: { checking_balance: "50000.00", ar_open_total: "0.00", ap_open_total: "0.00", credit_card_balance: "0.00", ytd_net_income: "12000.00", open_invoices_count: 0, open_bills_count: 0 } },
        });
      }
      if (url.pathname.endsWith("/finance/schedule-f")) {
        return jsonResp({
          ok: true,
          data: {
            company: "US01",
            from: "2026-01-01",
            to: "2026-12-31",
            basis: "cash",
            currency: "USD",
            part_i_income: [],
            gross_farm_income_line_9: "0.00",
            part_ii_expenses: [],
            total_farm_expenses_line_33: "0.00",
            net_farm_profit_line_34: "0.00",
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    const sideView = renderLiveView(
      "midwest-mfg",
      "enterprise_mfg",
      <Sidebar />,
    );
    fireEvent.click(screen.getByTestId("studio-switcher"));
    fireEvent.click(screen.getByTestId("studio-tickets"));
    await waitFor(() => {
      const qualBtn = screen.getByRole("button", { name: /Quality/i });
      expect(qualBtn).toHaveTextContent("3");
    });
    sideView.unmount();

    // 5. Checkbook multi-year dates, Deposit clears expense category, Checks tab defaults to preprinted + calibration + alignment test
    const bankView = renderLiveView("callahan-farm", "ag_farm", <BankingReconView />);
    await waitFor(() => {
      const reg = screen.getByTestId("checkbook-register-table");
      expect(reg).toHaveTextContent("Dec 25, 2025");
      expect(reg).toHaveTextContent("Jan 5, 2026");
    });

    fireEvent.change(screen.getByTestId("quick-entry-category"), { target: { value: "6260" } });
    expect(screen.getByTestId("quick-entry-category")).toHaveValue("6260");
    fireEvent.change(screen.getByTestId("quick-entry-deposit"), { target: { value: "4200.00" } });
    expect(screen.getByTestId("quick-entry-category")).toHaveValue("");

    fireEvent.click(screen.getByTestId("tab-checks-batch-print"));
    await waitFor(() => {
      expect(screen.getByTestId("batch-check-stock-select")).toHaveValue("preprinted");
    });
    fireEvent.change(screen.getByTestId("check-offset-x-input"), { target: { value: "1.5" } });
    fireEvent.change(screen.getByTestId("check-offset-y-input"), { target: { value: "-2" } });
    fireEvent.click(screen.getByTestId("check-alignment-test-btn"));
    await waitFor(() => {
      expect(
        requests.some((r) => r.path.endsWith("/docs/checks/alignment-test") && r.method === "POST"),
      ).toBe(true);
    });
    const alignReq = requests.find((r) => r.path.endsWith("/docs/checks/alignment-test"))!;
    expect(alignReq.body).toMatchObject({
      preprinted_stock: true,
      offset_x_mm: 1.5,
      offset_y_mm: -2,
    });
    bankView.unmount();

    // 6. Receipts default to Accounts Payable, accounts read by name, a negative split line nets; checks list every bank account; 1099 thresholds by year
    const moView = renderLiveView("callahan-farm", "ag_farm", <MoneyOutView />);
    await waitFor(() => {
      expect(screen.getByTestId("receipt-suggested-gl-RCP-COOP-1")).toHaveTextContent("6260 — Seeds & Plants");
      const billRow = screen
        .getAllByText("Heartland Co-op")
        .map((el) => el.closest("tr"))
        .find((tr) => tr?.textContent?.includes("Pay bill"));
      expect(billRow).toHaveTextContent("Seeds & Plants");
    });
    fireEvent.click(screen.getByTestId("approve-receipt-btn-RCP-COOP-1"));
    const paidFrom = await screen.findByTestId("receipt-paid-from-select");
    expect(paidFrom).toHaveValue("2100");
    expect(paidFrom).toHaveTextContent("2100 — Co-op Bills (unpaid bill)");
    expect(paidFrom).toHaveTextContent("1100 — Prairie Farm Checking");
    expect(paidFrom).toHaveTextContent("1125 — Grain Operating Checking");
    expect(paidFrom).not.toHaveTextContent("2510");
    fireEvent.change(screen.getByLabelText(/^Amount \(\$\)$/i), { target: { value: "24594.00" } });
    fireEvent.click(screen.getByTestId("receipt-add-split-btn"));
    const amtInputs = screen.getAllByLabelText(/^Amount \(\$\)$/i);
    fireEvent.change(amtInputs[1], { target: { value: "-320.00" } });
    expect(screen.getByTestId("receipt-splits-net-total")).toHaveTextContent("$24,274.00");
    fireEvent.click(screen.getByTestId("confirm-approve-receipt-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.receipts.approve"))).toBe(true);
    });
    const approveReq = requests.find((r) => r.path.endsWith("/books/op/books.receipts.approve"))!;
    expect(approveReq.body).toMatchObject({
      paid_from_account: "2100",
      splits: [
        expect.objectContaining({ amount: "24594.00" }),
        expect.objectContaining({ amount: "-320.00" }),
      ],
    });

    // Dynamic bank accounts & preprinted default on Checks tab
    fireEvent.click(screen.getByTestId("tab-checks"));
    const bankSelect = await screen.findByTestId("money-out-check-bank-select");
    expect(bankSelect.textContent).toContain("1100 — Prairie Farm Checking");
    expect(bankSelect.textContent).toContain("1125 — Grain Operating Checking");
    expect(bankSelect.textContent).not.toContain("1105 — Secondary Checking");
    expect(screen.getByTestId("money-out-check-stock-select")).toHaveValue("preprinted");

    // 1099-NEC / 1099-MISC tab threshold copy ($2,000 for 2026+, $600 for 2025)
    fireEvent.click(screen.getByTestId("tab-1099-summary"));
    expect(screen.getByTestId("tab-1099-summary")).toHaveTextContent("1099s");
    fireEvent.change(screen.getByTestId("tax-year-1099-select"), { target: { value: "2026" } });
    await waitFor(() => {
      expect(screen.getByTestId("1099-summary-heading")).toHaveTextContent("$2,000");
      expect(screen.getByTestId("1099-below-threshold-heading")).toHaveTextContent("$2,000");
    });
    fireEvent.change(screen.getByTestId("tax-year-1099-select"), { target: { value: "2025" } });
    await waitFor(() => {
      expect(screen.getByTestId("1099-summary-heading")).toHaveTextContent("$600");
      expect(screen.getByTestId("1099-below-threshold-heading")).toHaveTextContent("$600");
    });
    moView.unmount();

    // 7. AssetsLoansTaxView formats Macrs5_150Db and keeps a farm's CCC loans with its loans
    const assetsView = renderLiveView("callahan-farm", "ag_farm", <AssetsLoansTaxView />);
    await waitFor(() => {
      expect(screen.getByTestId("asset-macrs-label-FA-5YR")).toHaveTextContent("MACRS 5-Yr (150% DB)");
    });
    fireEvent.click(screen.getByTestId("assets-tab-loans"));
    expect(assetsView.container.textContent).toContain("Loans, CCC loans and lines of credit");
    assetsView.unmount();

    // 8. The overview keeps setup in its menu, and its Schedule F link opens Schedule F
    function OverviewToReportsHarness() {
      const { destination } = useAppState();
      return destination === "books.reports" ? (
        <ReportsCpaView />
      ) : (
        <BooksOverviewView offlineQueuedCount={0} />
      );
    }
    const ovRepView = renderLiveView("callahan-farm", "ag_farm", <OverviewToReportsHarness />);
    await waitFor(() => {
      expect(screen.getByTestId("books-overview-write-check-btn")).toBeInTheDocument();
      expect(screen.getByTestId("books-overview-upload-receipt-btn")).toBeInTheDocument();
      expect(screen.getByTestId("books-overview-more-btn")).toBeInTheDocument();
    });
    expect(screen.queryByTestId("books-overview-tax-info-btn")).not.toBeInTheDocument();
    expect(screen.queryByTestId("books-overview-opening-bal-btn")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("books-overview-reports-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("schedule-f-statement")).toBeInTheDocument();
    });
    ovRepView.unmount();
  });

  it("renders Retained Earnings 3100 on Balance Sheet (while matching 3100 or 3200) and a farm's payroll wages to 6220 Labor Hired", async () => {
    let retainedMode: "separate" | "code3100" | "code3200" = "separate";
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/finance/statements")) {
        const balanceSheet =
          retainedMode === "separate"
            ? {
                assets: { "1100": "50000.00" },
                liabilities: {},
                equity_accounts: { "3000": "20000.00" },
                retained_earnings: "18000.00",
                current_period_net_income: "12000.00",
                total_assets: "50000.00",
                total_liabilities: "0.00",
                total_equity: "50000.00",
                is_balanced: true,
              }
            : retainedMode === "code3100"
              ? {
                  assets: { "1100": "50000.00" },
                  liabilities: {},
                  equity_accounts: { "3000": "20000.00", "3100": "18000.00" },
                  current_period_net_income: "12000.00",
                  total_assets: "50000.00",
                  total_liabilities: "0.00",
                  total_equity: "50000.00",
                  is_balanced: true,
                }
              : {
                  assets: { "1100": "50000.00" },
                  liabilities: {},
                  equity_accounts: { "3000": "20000.00", "3200": "18000.00" },
                  current_period_net_income: "12000.00",
                  total_assets: "50000.00",
                  total_liabilities: "0.00",
                  total_equity: "50000.00",
                  is_balanced: true,
                };
        return jsonResp({
          ok: true,
          data: {
            income_statement: {
              account_balances: { "4120": "12000.00" },
              account_sections: { "4120": "revenue" },
              total_revenue: "12000.00",
              total_cogs: "0.00",
              gross_margin: "12000.00",
              total_opex: "0.00",
              net_income: "12000.00",
            },
            balance_sheet: balanceSheet,
            trial_balance: { lines: [] },
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.accounts.list")) {
        return jsonResp({ ok: true, data: [] });
      }
      if (url.pathname.endsWith("/books/op/books.assets.list")) {
        return jsonResp({ ok: true, data: { assets: [] } });
      }
      if (url.pathname.endsWith("/books/op/books.loans.list")) {
        return jsonResp({ ok: true, data: { loans: [] } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    const repSeparate = renderLiveView("callahan-farm", "ag_farm", <ReportsCpaView />);
    fireEvent.click(screen.getByRole("tab", { name: /Balance Sheet/i }));
    await waitFor(() => {
      expect(screen.getByTestId("bs-retained-earnings")).toHaveTextContent("$18,000.00");
    });
    expect(screen.getByRole("cell", { name: "Equity" })).toBeVisible();
    expect(screen.getByTestId("bs-retained-earnings").closest("tr")?.textContent).toContain("3100");
    expect(screen.getByTestId("bs-retained-earnings").closest("tr")?.textContent).toContain("Retained Earnings");
    repSeparate.unmount();

    // Direct 3100 equity account renders as Retained Earnings
    retainedMode = "code3100";
    const rep3100 = renderLiveView("callahan-farm", "ag_farm", <ReportsCpaView />);
    fireEvent.click(screen.getByRole("tab", { name: /Balance Sheet/i }));
    await waitFor(() => {
      expect(screen.getByTestId("bs-retained-earnings")).toHaveTextContent("$18,000.00");
    });
    expect(screen.getByTestId("bs-retained-earnings").closest("tr")?.textContent).toContain("3100");
    rep3100.unmount();

    // Direct 3200 equity account remains recognized as Retained Earnings
    retainedMode = "code3200";
    const rep3200 = renderLiveView("callahan-farm", "ag_farm", <ReportsCpaView />);
    fireEvent.click(screen.getByRole("tab", { name: /Balance Sheet/i }));
    await waitFor(() => {
      expect(screen.getByTestId("bs-retained-earnings")).toHaveTextContent("$18,000.00");
    });
    expect(screen.getByTestId("bs-retained-earnings").closest("tr")?.textContent).toContain("3200");
    rep3200.unmount();

    // A farm's payroll wages post to 6220 Labor Hired; a shop's wages carry no farm account
    const agAssets = renderLiveView("callahan-farm", "ag_farm", <AssetsLoansTaxView />);
    fireEvent.click(await screen.findByTestId("assets-tab-payroll"));
    fireEvent.click(await screen.findByTestId("payroll-import-btn"));
    expect(screen.getByLabelText("Gross wages (6220 Labor Hired)")).toBeInTheDocument();
    agAssets.unmount();

    const shopAssets = renderLiveView("acme-cnc", "cnc_job_shop", <AssetsLoansTaxView />);
    fireEvent.click(await screen.findByTestId("assets-tab-payroll"));
    fireEvent.click(await screen.findByTestId("payroll-import-btn"));
    expect(screen.getByLabelText("Gross wages")).toBeInTheDocument();
    expect(screen.queryByLabelText(/H-2A/)).not.toBeInTheDocument();
    shopAssets.unmount();
  });

  it("RegisterLoanModal starts with the lender, amount and rate blank, and books no loan money unless a bank account is chosen", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method: init?.method ?? "GET", path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/books/op/books.accounts.list")) {
        return jsonResp({
          ok: true,
          data: [
            { code: "1100", name: "Farm Checking", account_type: "asset", role: "bank", active: true },
            { code: "2500", name: "Term Equipment Loans", account_type: "liability", role: "loan_payable", active: true },
          ],
        });
      }
      if (url.pathname.endsWith("/books/op/books.loans.register")) {
        return jsonResp({ ok: true, data: { loan_id: "LN-TEST-1" } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    const onClose = vi.fn();
    renderLiveView("callahan-farm", "ag_farm", <RegisterLoanModal open={true} onClose={onClose} />);

    const drawer = await screen.findByTestId("register-loan-drawer");
    const proceedsSelect = within(drawer).getByTestId("register-loan-proceeds-select") as HTMLSelectElement;
    const principalInput = within(drawer).getByTestId("register-loan-principal-input") as HTMLInputElement;
    const aprInput = within(drawer).getByTestId("register-loan-apr-input") as HTMLInputElement;

    expect(proceedsSelect.value).toBe("");
    expect(proceedsSelect.selectedOptions[0]?.textContent).toContain("an existing loan, or already in the checkbook");
    expect(principalInput.value).toBe("");
    expect(principalInput.placeholder).toBe("e.g. 75000.00");
    expect(aprInput.value).toBe("");
    expect(aprInput.placeholder).toBe("e.g. 6.75");

    // Submitting without a starting principal blocks registration with validation guidance
    fireEvent.change(within(drawer).getByLabelText(/^Lender$/i), {
      target: { value: "Farm Credit Services" },
    });
    fireEvent.submit(drawer.querySelector("form")!);
    expect(requests.some((r) => r.path.endsWith("/books/op/books.loans.register"))).toBe(false);
    await waitFor(() => {
      expect(document.body.textContent).toContain("Enter a starting principal amount");
    });

    // Submitting with explicit principal and APR registers without booking phantom cash proceeds
    fireEvent.change(principalInput, { target: { value: "42000.00" } });
    fireEvent.change(aprInput, { target: { value: "6.25" } });
    fireEvent.submit(drawer.querySelector("form")!);

    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/books/op/books.loans.register"))).toBe(true);
    });
    const regReq = requests.find((r) => r.path.endsWith("/books/op/books.loans.register"))!;
    expect(regReq.body).toMatchObject({
      lender_name: "Farm Credit Services",
      original_principal: "42000.00",
      apr_percent: "6.250",
    });
    expect(regReq.body as Record<string, unknown>).not.toHaveProperty("proceeds_account");
  });

  it("requires a chosen category on every check line and never saves an earlier choice after typing", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method: init?.method ?? "GET", path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/books/op/books.checks.next_number")) {
        return jsonResp({ ok: true, data: { next_check_number: "1104" } });
      }
      if (url.pathname.endsWith("/books/op/books.checks.write")) {
        return jsonResp({ ok: true, data: { check_id: "CHK-1104", check_number: "1104" } });
      }
      return jsonResp({ ok: true, data: { items: [], total: 0 } });
    });

    const accounts = [
      { code: "1100", name: "Farm Checking", role: "bank", accountType: "asset", balance: "50000.00", active: true },
      { code: "6280", name: "Farm Supplies", role: "expense", accountType: "expense", balance: "1200.00", active: true },
      { code: "6190", name: "Gasoline, Diesel & Oil", role: "expense", accountType: "expense", balance: "4200.00", active: true },
    ];

    renderLiveView(
      "callahan-farm",
      "ag_farm",
      <CheckbookWriteCheckModal
        onPrint={vi.fn()}
        open={true}
        onClose={vi.fn()}
        defaultBankAccount="1100"
        bankAccounts={[accounts[0]]}
        allAccounts={accounts}
      />,
    );

    const drawer = await screen.findByTestId("checkbook-write-check-drawer");
    const acctInput = within(drawer).getByTestId("checkbook-check-account-0") as HTMLInputElement;
    expect(acctInput.value).toBe("");
    fireEvent.change(within(drawer).getByLabelText(/Pay to the Order of/i), {
      target: { value: "Lakeshore Bulk Fuel & Oil" },
    });
    fireEvent.change(within(drawer).getByLabelText(/^Amount$/i), { target: { value: "250.00" } });
    const save = within(drawer).getByTestId("checkbook-write-check-submit");
    const print = within(drawer).getByTestId("checkbook-write-check-print-btn");
    const writes = () => requests.filter((r) => r.path.endsWith("/books/op/books.checks.write"));
    fireEvent.click(print);
    expect(writes()).toHaveLength(0);

    fireEvent.change(acctInput, { target: { value: "6280" } });
    fireEvent.blur(acctInput);
    expect(acctInput.value).toBe("6280 — Farm Supplies");
    for (const query of ["6280 — Diesel", "9999", "Gasoline"]) {
      fireEvent.change(acctInput, { target: { value: query } });
      fireEvent.blur(acctInput);
      expect(acctInput).toHaveValue(query);
      expect(acctInput).toHaveAttribute("data-value", "");
      expect(acctInput).toBeInvalid();
      expect(drawer).toHaveTextContent("Choose an account from the list.");
      fireEvent.click(print);
      fireEvent.click(save);
      expect(writes()).toHaveLength(0);
    }

    fireEvent.focus(acctInput);
    const listbox = await within(drawer).findByTestId("checkbook-check-account-0-listbox");
    fireEvent.click(within(listbox).getByRole("option", { name: /6190 — Gasoline, Diesel & Oil/i }));
    expect(acctInput).toHaveValue("6190 — Gasoline, Diesel & Oil");
    expect(acctInput).toBeValid();

    fireEvent.click(within(drawer).getByTestId("checkbook-check-add-split-btn"));
    const second = within(drawer).getByTestId("checkbook-check-account-1");
    expect(second).toHaveValue("");
    fireEvent.change(drawer.querySelector("#cb-chk-line-amt-1")!, { target: { value: "40.00" } });
    fireEvent.click(print);
    fireEvent.submit(drawer.querySelector("form")!);
    expect(writes()).toHaveLength(0);
    fireEvent.change(second, { target: { value: "6280" } });
    fireEvent.change(drawer.querySelector("#cb-chk-line-amt-1")!, { target: { value: "" } });
    fireEvent.click(print);
    fireEvent.submit(drawer.querySelector("form")!);
    expect(writes()).toHaveLength(0);
    const written = within(drawer).getByLabelText("Check amount");
    const total = within(drawer).getByTestId("checkbook-check-net-total");
    const line = (n: number, value: string) =>
      fireEvent.change(drawer.querySelector(`#cb-chk-line-amt-${n}`)!, { target: { value } });
    expect(written).toHaveValue("250.00");
    fireEvent.change(written, { target: { value: "$1,320.00" } });
    line(0, "1000");
    line(1, "32");
    expect(total).toHaveTextContent("$288.00 left to assign");
    expect(save).toBeDisabled();
    expect(print).toBeDisabled();
    fireEvent.submit(drawer.querySelector("form")!);
    expect(writes()).toHaveLength(0);
    line(1, "320.01");
    expect(total).toHaveTextContent("$0.01 over the check amount");
    line(1, "320.001");
    expect(total).toHaveTextContent("Use dollars and cents");
    expect(save).toBeDisabled();
    line(1, "320");
    expect(total).toHaveTextContent("Amounts add up");
    expect(print).toBeEnabled();
    line(0, "1,350.05");
    line(1, "-30.05");
    expect(save).toBeEnabled();
    expect(written).toHaveValue("$1,320.00");
    fireEvent.click(within(drawer).getByLabelText("Remove category 2"));
    expect(within(drawer).getByLabelText("Amount")).toHaveValue("$1,320.00");
    fireEvent.click(save);
    await waitFor(() => expect(writes()).toHaveLength(1));
    expect(writes()[0].body).toMatchObject({
      issue_method: "handwritten",
      bank_account_code: "1100",
      payee_name: "Lakeshore Bulk Fuel & Oil",
      lines: [expect.objectContaining({ account_code: "6190", amount: "1320.00" })],
    });
  });

  it("filters receipts by their displayed total and opens the selected original", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method: init?.method ?? "GET", path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/books/op/books.receipts.list")) {
        return jsonResp({
          ok: true,
          data: {
            receipts: [
              {
                receipt_id: "RCP-APP-1",
                attachment_id: "ATT-APP-1",
                sha256: "abc123",
                filename: "tractor-parts.jpg",
                mime_type: "image/jpeg",
                status: "approved",
                linked_journal_id: "JE-RCP-1",
                approved_vendor: "Midwest Implement",
                approved_date: "2026-06-14",
                approved_total: "315.40",
                ocr_raw_text: "MIDWEST IMPLMT\nFILTER KIT 315.40",
                extracted: { vendor: "Midwest Implement", date: "2026-06-14", total: "47.83", suggested_category: "6280" },
              },
              {
                receipt_id: "RCP-PEND-2",
                attachment_id: "ATT-PEND-2",
                sha256: "def456",
                filename: "shop-supplies.png",
                mime_type: "image/png",
                status: "needs_review",
                extracted: { vendor: "Tractor Supply", date: "2026-06-15", total: "47.83", suggested_category: "6280" },
              },
              ...[
                { id: "DUPLICATE-TOTAL", vendor: "Ridge Hardware", total: "47.8300" },
                { id: "LARGER-TOTAL", vendor: "Central Supply", total: "147.83" },
                { id: "ZERO-TOTAL", vendor: "Pine Supply", total: "0.00" },
                { id: "UNKNOWN-TOTAL", vendor: "Cedar Parts", total: null },
              ].map(({ id, vendor, total }) => ({
                receipt_id: id,
                attachment_id: "ATT-" + id,
                filename: id.toLowerCase() + ".png",
                mime_type: "image/png",
                status: "needs_review",
                extracted: { vendor, date: "2026-06-16", total, suggested_category: "6280" },
              })),
            ],
          },
        });
      }
      if (url.pathname.endsWith("/finance/journal")) {
        return jsonResp({
          ok: true,
          data: {
            entries: [
              {
                id: "JE-RCP-1",
                date: "2026-06-14",
                description: "Receipt RCP-APP-1 — Midwest Implement",
                reference: "RCP-APP-1",
                is_reversed: false,
                total_debit: "315.40",
                total_credit: "315.40",
                lines: [
                  { account: "6280", account_name: "Farm Supplies", debit: "315.40", credit: "0.00", memo: "Filter kit" },
                  { account: "1100", account_name: "Farm Checking", debit: "0.00", credit: "315.40", memo: "Paid receipt RCP-APP-1 (Midwest Implement)" },
                ],
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/books/op/books.attachments.read")) {
        return jsonResp({
          ok: true,
          data: {
            meta: { mime_type: "image/jpeg" },
            content_base64: btoa("fake-jpeg-bytes"),
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    const coa = [
      { code: "6280", name: "Farm Supplies", role: "expense" },
      { code: "6170", name: "Fertilizers & Lime", role: "expense" },
    ];

    renderLiveView("callahan-farm", "ag_farm", <ReceiptInboxPanel coaAccounts={coa} />);

    // Rows lead with what a person recognizes, never the receipt id or file name
    expect(await screen.findByTestId("receipt-vendor-RCP-APP-1")).toHaveTextContent("Midwest Implement");
    expect(screen.getByTestId("receipt-vendor-RCP-PEND-2")).toHaveTextContent("Tractor Supply");
    const inbox = screen.getByTestId("receipt-inbox-panel");
    expect(inbox).toHaveTextContent("Jun 14, 2026");
    expect(inbox).not.toHaveTextContent("RCP-APP-1");
    expect(inbox).not.toHaveTextContent("tractor-parts.jpg");

    const totalFilter = within(inbox).getByRole("searchbox", { name: "Filter receipts by total" });
    const filter = (value: string) => fireEvent.change(totalFilter, { target: { value } });
    for (const amount of ["47.83", "$47.83"]) {
      filter(amount);
      expect(within(inbox).getAllByText("$47.83")).toHaveLength(2);
      expect(within(inbox).getByText("2 receipts to review")).toBeVisible();
      expect(within(inbox).getByRole("row", { name: /Jun 15, 2026.*Tractor Supply.*To review/ })).toBeVisible();
      expect(within(inbox).getByRole("row", { name: /Jun 16, 2026.*Ridge Hardware.*To review/ })).toBeVisible();
      expect(within(inbox).queryByText("Central Supply")).toBeNull();
      expect(within(inbox).queryByText("Midwest Implement")).toBeNull();
    }
    filter("unknown");
    expect(within(inbox).getByRole("status")).toHaveTextContent("Enter a total");
    expect(within(inbox).queryByText("Pine Supply")).toBeNull();
    filter("0");
    expect(within(inbox).getByText("Pine Supply")).toBeVisible();
    expect(within(inbox).queryByText("Cedar Parts")).toBeNull();
    filter("47.84");
    expect(within(inbox).getByRole("status")).toHaveTextContent("No receipts with that total");
    filter("");
    expect(within(inbox).getByText("Cedar Parts")).toBeVisible();
    expect(within(inbox).getByText("Central Supply")).toBeVisible();

    filter("315.40");
    const viewReceiptBtn = await screen.findByTestId("view-receipt-file-RCP-APP-1");
    fireEvent.click(viewReceiptBtn);
    const previewModal = await screen.findByTestId("receipt-file-preview-modal");
    await waitFor(() => {
      expect(within(previewModal).getByAltText("tractor-parts.jpg")).toBeInTheDocument();
    });
    expect(
      requests.some(
        (r) =>
          r.path.endsWith("/books/op/books.attachments.read") &&
          (r.body as Record<string, unknown>)?.attachment_id === "ATT-APP-1",
      ),
    ).toBe(true);
    fireEvent.click(within(previewModal).getAllByRole("button", { name: /^Close$/i })[0]);

    // View entry embeds original receipt image prominently and keeps raw OCR collapsed in <details>
    fireEvent.click(screen.getByTestId("view-receipt-entry-RCP-APP-1"));
    const entryDrawer = await screen.findByTestId("receipt-entry-drawer");
    await waitFor(() => {
      expect(within(entryDrawer).getByAltText("tractor-parts.jpg")).toBeInTheDocument();
    });
    expect(entryDrawer).not.toHaveTextContent("JE-RCP-1");
    expect(entryDrawer).toHaveTextContent("$315.40");
    expect(entryDrawer).toHaveTextContent("6280 — Farm Supplies");
    const ocrDetails = within(entryDrawer).getByTestId("receipt-entry-ocr-details") as HTMLDetailsElement;
    expect(ocrDetails.open).toBe(false);
    expect(ocrDetails).toHaveTextContent("Show the text read from the receipt");
    fireEvent.click(within(entryDrawer).getAllByRole("button", { name: /^Close$/i })[0]);

    // Pending receipt approve drawer displays readable code — name label in split account selector
    filter("$47.83");
    fireEvent.click(screen.getByTestId("approve-receipt-btn-RCP-PEND-2"));
    const approveDrawer = await screen.findByTestId("approve-receipt-drawer");
    expect(await within(approveDrawer).findByAltText("shop-supplies.png")).toBeVisible();
    const splitAcct = within(approveDrawer).getByTestId("receipt-split-account-0") as HTMLInputElement;
    expect(splitAcct.value).toBe("6280 — Farm Supplies");
    expect(requests.filter((r) => r.path.endsWith("/books/op/books.receipts.list"))).toHaveLength(1);
  });

  it("opens farm registers first and starts each new invoice on the invoices tab with a blank customer", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async () => jsonResp({ ok: true, data: [] }));

    const moneyInView = renderLiveView(
      "callahan-farm",
      "ag_farm",
      <MoneyInView offlineSync={makeMockOfflineSync()} />,
    );

    expect(await screen.findByTestId("tab-money-in-farm")).toHaveClass("active");
    expect(screen.queryByTestId("new-invoice-btn")).not.toBeInTheDocument();
    const farmTablist = await screen.findByTestId("farm-registers-tablist");
    const registers = within(farmTablist).getAllByRole("tab");
    expect(registers).toHaveLength(6);
    for (const register of registers) {
      fireEvent.click(register);
      expect(register).toHaveAttribute("aria-selected", "true");
    }
    expect(screen.getByTestId("farm-crop-share-register")).toBeVisible();
    fireEvent.click(screen.getByTestId("tab-money-in-invoices"));
    fireEvent.click(await screen.findByTestId("new-invoice-btn"));
    let form = within(await screen.findByTestId("create-invoice-drawer"));
    fireEvent.change(form.getByLabelText("Customer Name"), { target: { value: "Valley Grain Elevator" } });
    fireEvent.click(form.getByRole("button", { name: "Cancel" }));
    fireEvent.click(screen.getByTestId("new-invoice-btn"));
    form = within(await screen.findByTestId("create-invoice-drawer"));
    expect(form.getByLabelText("Customer Name")).toHaveValue("");
    moneyInView.unmount();
  });

});
