import { StrictMode } from "react";
import { JobsView } from "../issues/JobsView";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import * as format from "../../lib/format";
import { jsonResp, renderLive } from "../../test/liveView";
import type { SalesOrderLineRecord, ShipSalesOrderRequest } from "../../types/domain";
import { SalesAtpModal } from "./SalesAtpModal";
import { SalesCpqView } from "./SalesCpqView";
import salesSample from "./SalesSample.json";

afterEach(() => {
  cleanup();
  sessionStorage.clear();
  vi.restoreAllMocks();
});

function ok(data: unknown) {
  return jsonResp({ ok: true, data });
}

it("saves and orders only the checked variant, even if an earlier price arrives last", async () => {
  let releaseOldPrice: (() => void) | undefined;
  let quote: Record<string, unknown> | undefined;
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const body = JSON.parse(String(init?.body ?? "{}"));
    if (path.endsWith("/master/customers")) {
      return ok({ items: [{ id: "C1", data: { id: "C1", name: "Badger", currency: "USD" } }] });
    }
    if (path.endsWith("/configurator/families")) {
      return ok({ families: [{
        family_id: "VALVE", name: "Valve", revision: "A", currency: "USD", base_price: "665",
        super_bom_items: 5, super_routing_ops: 3,
        characteristics: [{
          name: "seal_kit", label: "Seal", characteristic: { type: "enum", domain: ["Buna", "Viton"] }, default: "Buna",
        }],
      }] });
    }
    if (path.endsWith("/configurator/configure")) {
      if (body.qty === 2) await new Promise<void>((resolve) => { releaseOldPrice = resolve; });
      const seal = body.selections.seal_kit;
      const price = seal === "Viton" ? 720 : 665;
      return ok({
        family_id: "VALVE", status: "verified", configured_sku: `V-${seal}-${body.qty}`,
        description: `Valve — Seal: ${seal}`, qty: body.qty, unit_price: String(price), extended_price: String(price * body.qty),
        currency: "USD", customer_id: body.customer_id, customer_name: body.customer_id && "Badger",
        configuration: { family_id: "VALVE" }, lead_days: 8,
        bom_lines: [{ part_id: "SEAL", description: "Seal", qty: { value: "1", unit: "ea" } }],
        routing: { plant: "DE01", operations: [{ seq: 10, description: "Fit seal" }] },
        component_atp: {
          production_plant_id: "DE01", estimated_ship_date: "2027-01-10", all_components_available: false,
          total_lead_time_days: 8, material_lead_time_days: 5, shop_lead_time_days: 3,
          quote_note: "Estimated lead time at DE01 is 8 calendar days. Shipment depends on receiving the missing components.",
          per_component: [{
            part_id: "SEAL", required_qty: "3", available_at_plant: "2", shortage_qty: "1",
            component_ready: false, item_lead_time_days: 5,
            stock_by_plant: [{ plant_id: "DE01", available: "2" }, { plant_id: "US01", available: "2" }],
          }],
        },
      });
    }
    if (path.endsWith("/sales/quotes") && init?.method === "POST") {
      quote = { ...body, id: "Q42", status: "draft" };
      return ok({ quote });
    }
    return ok({ items: [], quotes: quote ? [quote] : [], families: [], positions: [], members: [], pruned: [], escalations: [] });
  });
  renderLive("ridgeway-cnc", "cnc_job_shop", <SalesCpqView workspace="quotes" />, {
    capabilities: { can_write_sales: true, can_configure_quote: true },
  });
  fireEvent.click(await screen.findByTestId("sales-tab-configurator"));
  expect(await screen.findByTestId("configurator-save-quote-btn")).toBeDisabled();
  const options = screen.getByTestId("configurator-options-card");
  expect(options).toHaveTextContent("Seal · Default");
  expect(options).toHaveTextContent("1 component · 1 operation");
  expect(options).not.toHaveTextContent("5 BOM parts");
  fireEvent.change(screen.getByTestId("configurator-customer-select"), { target: { value: "C1" } });
  await waitFor(() => expect(screen.getByTestId("configurator-save-quote-btn")).toBeEnabled());
  const quantity = screen.getByTestId("configurator-qty-input");
  fireEvent.change(quantity, { target: { value: "2" } });
  expect(screen.queryByTestId("configurator-create-order-btn")).toBeNull();
  fireEvent.click(screen.getByTestId("configurator-run-btn"));
  await waitFor(() => expect(releaseOldPrice).toBeDefined());
  fireEvent.change(quantity, { target: { value: "3" } });
  fireEvent.click(screen.getByTestId("cfg-pill-seal_kit-Viton"));
  expect(screen.queryByTestId("configurator-sku")).toBeNull();
  fireEvent.click(screen.getByTestId("configurator-run-btn"));
  expect(await screen.findByTestId("configurator-sku")).toHaveTextContent("V-Viton-3");
  await act(async () => releaseOldPrice!());
  expect(options).not.toHaveTextContent("Seal · Default");
  expect(screen.getByTestId("configurator-production")).toHaveTextContent("DE01");
  expect(screen.getByTestId("configurator-production")).toHaveTextContent("Need 1 × SEAL");
  const stock = screen.getByTestId("configurator-component-atp-card");
  expect(stock).toHaveTextContent("Parts needed at DE01");
  expect(stock).toHaveTextContent("2 at US01");
  expect(within(stock).getByRole("cell", { name: "1" })).toHaveAttribute("data-label", "Shortage");
  fireEvent.click(screen.getByTestId("configurator-save-quote-btn"));
  expect(await screen.findByTestId("configurator-saved-quote-banner")).toHaveTextContent("Q42");
  expect(quote).toMatchObject({
    customer_id: "C1",
    lines: [{
      item_id: "V-Viton-3", qty: "3", description: "Valve — Seal: Viton", unit_price: "720", line_total: "2160",
      configuration_json: { selections: { seal_kit: "Viton" }, lead_days: 8, estimated_ship_date: "2027-01-10" },
      configured_routing_json: { plant: "DE01" },
    }],
  });
  expect(quote!.notes).toBe(screen.getByTestId("configurator-atp-ship-date").textContent);
  expect(quote!.notes).toContain("Shipment depends on receiving the missing components");
  expect(quote!.notes).not.toContain("seal_kit");
  fireEvent.click(screen.getByTestId("configurator-create-order-btn"));
  expect(await screen.findByTestId("so-modal-customer-select")).toBeDisabled();
  expect(screen.getByTestId("so-line-mto-badge-0").closest("tr")).toHaveTextContent("Valve — Seal: Viton");
  expect(screen.getByLabelText("Fulfillment Plant")).toHaveValue("DE01");
  expect(screen.getByLabelText("Fulfillment Plant")).toBeDisabled();
  expect(screen.getByTestId("so-modal-req-date-input")).toHaveValue("2027-01-10");
  fireEvent.click(within(screen.getByTestId("sales-order-modal")).getByRole("button", { name: "Cancel" }));
  fireEvent.click(screen.getByRole("button", { name: "Review and share quote" }));
  const savedRow = await screen.findByTestId("quote-review-Q42");
  expect(screen.getByRole("button", { name: "Quotes (1)" })).toBeInTheDocument();
  expect(savedRow).toHaveTextContent("Draft");
  fireEvent.click(screen.getByTestId("quote-award-Q42"));
  const drawer = await screen.findByTestId("award-quote-drawer");
  expect(drawer).toHaveTextContent("3 ea × $720.00");
  expect(drawer).toHaveTextContent("Valve — Seal: Viton");
  expect(within(drawer).getByLabelText("Fulfillment plant")).toHaveValue("DE01");
  expect(within(drawer).getByLabelText("Fulfillment plant")).toBeDisabled();
});

it("keeps build capacity separate from scheduled supply and retires the promise after an edit", async () => {
  vi.spyOn(globalThis, "fetch").mockImplementation(async (_, init) => {
    const body = JSON.parse(String(init?.body ?? "{}"));
    return ok({
      ...body, promised_date: body.allow_ctp ? "2027-01-15" : null, local_available: "14", qty_requested: "30",
      promised_qty: body.allow_ctp ? "30" : "26", shortage_qty: body.allow_ctp ? "0" : "4",
      can_promise_on_time: body.allow_ctp, ctp_date: body.allow_ctp ? "2027-01-15" : null,
      legs: [
        { kind: { kind: "local_unrestricted" }, available_date: "2027-01-05", qty: "14" },
        { kind: { kind: "local_scheduled_receipt", receipt_id: "PO-01" }, available_date: "2027-01-12", qty: "12" },
      ],
    });
  });
  const noop = () => {};
  renderLive("ridgeway-cnc", "cnc_job_shop", (
    <SalesAtpModal open onClose={noop} tenant="ridgeway-cnc" company="US01" isLiveServerConnected
      initial={{ partId: "VALVE", qtyRequested: "30", requestedPlant: "US01", requestedDate: "2027-01-20" }}
      items={[]} plants={[]} onOpenApprovals={noop} onToast={noop} onError={noop} />
  ));
  expect(await screen.findByTestId("atp-verdict-banner")).toHaveTextContent("Short 4");
  expect(screen.getByTestId("atp-promised-date")).toHaveTextContent("26 of 30 covered by Jan 12");
  fireEvent.click(screen.getByRole("button", { name: "Check capacity for 4 more" }));
  expect(screen.queryByTestId("atp-results-panel")).toBeNull();
  expect(await screen.findByTestId("atp-verdict-banner")).toHaveTextContent("if the extra build is scheduled");
  fireEvent.click(screen.getByRole("button", { name: "Show confirmed supply only" }));
  expect(await screen.findByTestId("atp-verdict-banner")).toHaveTextContent("Short 4");
  fireEvent.change(screen.getByTestId("atp-qty-input"), { target: { value: "35" } });
  expect(screen.queryByTestId("atp-results-panel")).toBeNull();
});

it("saves the priced part with one setup fee and awards it independently of later edits", async () => {
  let quote: Record<string, unknown> | undefined;
  let award: Record<string, unknown> | undefined;
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const body = JSON.parse(String(init?.body ?? "{}"));
    if (path.endsWith("/master/customers")) {
      return ok({ items: [{ id: "C1", data: { id: "C1", name: "Badger", currency: "USD" } }] });
    }
    if (path.endsWith("/sales/quote-matrix")) {
      return ok({ tiers: [{
        qty: 10, unit_price: "25", production_unit_price: "20", nre_charge_total: "50", tier_total: "250",
        lead_days: 7, gross_margin_pct: "32",
      }] });
    }
    if (path.endsWith("/sales/quotes") && init?.method === "POST") {
      quote = { ...body, id: "Q50", status: "draft" };
      return ok({ quote });
    }
    if (path.endsWith("/sales/quotes/Q50/award")) {
      award = body;
      return ok({ sales_order_id: "SO50" });
    }
    return ok({ items: [], quotes: quote ? [quote] : [], families: [], positions: [], members: [], pruned: [], escalations: [] });
  });
  renderLive("ridgeway-cnc", "cnc_job_shop", <SalesCpqView workspace="quotes" />, {
    capabilities: { can_write_sales: true, can_configure_quote: true },
  });
  fireEvent.click(await screen.findByTestId("quote-mode-cnc"));
  fireEvent.change(screen.getByLabelText("Customer"), { target: { value: "Badger" } });
  fireEvent.change(screen.getByLabelText("Part ID"), { target: { value: "V1" } });
  fireEvent.change(screen.getByLabelText(/Quantity Breaks/), { target: { value: "10" } });
  const save = screen.getByTestId("save-quote-btn");
  expect(save).toBeDisabled();
  fireEvent.click(screen.getByTestId("evaluate-quote-matrix-btn"));
  await waitFor(() => expect(save).toBeEnabled());
  fireEvent.change(screen.getByLabelText("Part ID"), { target: { value: "V2" } });
  expect(save).toBeDisabled();
  fireEvent.click(screen.getByTestId("evaluate-quote-matrix-btn"));
  await waitFor(() => expect(save).toBeEnabled());
  fireEvent.click(save);
  const awardButton = await screen.findByTestId("quote-award-Q50");
  expect(quote).toMatchObject({
    customer_id: "C1", title: "V2 Rev A", lines: [{ item_id: "V2" }],
    qty_options: [{ qty: "10", unit_price: "20.00", setup_fee: "50.00", total_price: "250.00" }],
  });
  fireEvent.click(awardButton);
  const drawer = await screen.findByTestId("award-quote-drawer");
  expect(drawer).toHaveTextContent("Badger");
  expect(drawer).toHaveTextContent("10 × $20.00 + $50.00 setup");
  fireEvent.click(screen.getByRole("button", { name: /Create sales order/ }));
  await waitFor(() => expect(award).toMatchObject({ selected_qty: "10", company: "US01", create_work_order: false }));
  expect(award).not.toHaveProperty("part_id");
});

function exportedLines(blob: Blob) {
  return new Promise<string[]>((resolve) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result).split(/\r?\n/));
    reader.readAsText(blob);
  });
}

it("quotes what the customer owes on both layouts, the printed list and CSV without changing the shipment", async () => {
  const line = { line_no: 1, item_id: "IND-B", description: "Merino wool", qty_ordered: "1", qty_shipped: "0", unit: "ea", unit_price: "18" };
  const common = {
    company: "US01", customer_id: "NELL", plant_id: "US01-01", currency: "USD",
    status: "confirmed", order_date: "2026-12-15", requested_date: "2026-12-18",
  };
  const hold = (id: string, tax_rate?: string, status = "confirmed") => ({
    ...common, id, status, lines: [{ ...line, configuration_json: { pickup_hold: { tax_rate, staff_note: "Yellow bag" } } }],
  });
  const orders = [
    hold("HELD", "7.5"), hold("UNKNOWN"), hold("EXEMPT", "7.5"), hold("ZERO", "0"),
    hold("COLLECTED", "7.5", "invoiced"), hold("RELEASED", "7.5", "cancelled"),
    { ...common, id: "SHIP", lines: [{ ...line, unit_price: "19" }] },
  ];
  const download = vi.spyOn(format, "triggerBlobDownload").mockImplementation(() => {});
  vi.spyOn(globalThis, "fetch").mockImplementation(async input => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (path.endsWith("/master/sales-orders")) return ok({ items: orders.map(data => ({ id: data.id, data })) });
    if (path.endsWith("/master/customers")) return ok({ items: [{ id: "NELL", data: { name: "Nell Brooks" } }] });
    if (path.endsWith("/readiness-summary")) return ok({
      by_order: Object.fromEntries(orders.filter(o => o.status === "confirmed").map(o =>
        [o.id, { can_ship: true, error_count: 0, warning_count: 0, tax_exempt: o.id === "EXEMPT" }])),
      open_orders: 5, ready_to_ship: 5, needs_attention: 0, open_order_value: "91",
      pickup_receipts: { COLLECTED: { invoice_id: "RCPT-1", date: "2026-12-16", tax_amount: "1.44", grand_total: "19.44" } },
    });
    return ok({ items: [], quotes: [], families: [], positions: [], members: [], escalations: [] });
  });
  renderLive("wool", "smb_general", <SalesCpqView />);
  await waitFor(() => expect(screen.getByTestId("so-row-HELD")).toHaveTextContent("Ready for pickup"));
  for (const key of ["so-row-", "so-mobile-card-"]) {
    const row = (id: string) => screen.getByTestId(key + id);
    expect(row("HELD")).toHaveTextContent("Dec 18, 2026");
    expect(row("HELD")).toHaveTextContent("$19.35");
    expect(row("HELD")).toHaveTextContent("Due at pickup");
    expect(row("HELD")).not.toHaveTextContent(/Ship|18\.00|Yellow bag/);
    expect(row("EXEMPT")).toHaveTextContent("$18.00Due at pickup");
    expect(row("ZERO")).toHaveTextContent("$18.00Due at pickup");
    expect(row("UNKNOWN")).toHaveTextContent("$18.00Before tax");
    expect(row("COLLECTED")).toHaveTextContent("Picked up");
    expect(row("COLLECTED")).toHaveTextContent("$19.44Receipt total");
    expect(row("RELEASED")).toHaveTextContent("Released");
    expect(row("RELEASED")).not.toHaveTextContent(/\$|Due|PDF/);
    expect(row("SHIP")).toHaveTextContent("$19.00");
    expect(row("SHIP")).not.toHaveTextContent("pickup");
  }
  fireEvent.click(screen.getByTestId("orders-sort-total"));
  const list = screen.getByTestId("sales-orders-table");
  expect(Array.from(list.querySelectorAll("tbody tr"), tr => tr.firstElementChild?.textContent).slice(0, 3))
    .toEqual(["COLLECTED", "HELD", "SHIP"]);
  act(() => { window.dispatchEvent(new Event("beforeprint")); });
  const paper = within(document.querySelector<HTMLElement>(".sales-print")!);
  expect(paper.getByText("HELD").parentElement).toHaveTextContent(/Pickup Dec 18, 2026.*\$19\.35/);
  expect(paper.getByText("SHIP").parentElement).toHaveTextContent(/Ship Dec 18, 2026.*\$19\.00/);
  expect(paper.getByText("Due at pickup · USD").parentElement).toHaveTextContent("$55.35");
  expect(paper.getByText("Before tax · USD").parentElement).toHaveTextContent("$18.00");
  expect(paper.getByText("Receipt total · USD").parentElement).toHaveTextContent("$19.44");
  act(() => { window.dispatchEvent(new Event("afterprint")); });
  fireEvent.click(screen.getByTestId("sales-export-open-orders"));
  const [header, ...csv] = await exportedLines(download.mock.calls[0][0]);
  expect(header).toContain("Pickup date,Sales tax,Due at pickup");
  expect(csv.find(row => row.startsWith("HELD,"))).toMatch(/2026-12-15,,US01-01,.*2026-12-18,1.35,19.35$/);
  expect(csv.find(row => row.startsWith("UNKNOWN,"))).toMatch(/2026-12-18,,$/);
  expect(csv.find(row => row.startsWith("SHIP,"))).toContain("2026-12-15,2026-12-18,US01-01");
  expect(csv.join(" ")).not.toMatch(/RELEASED|COLLECTED|Yellow bag/);
});

it("keeps both references and the same permitted actions in each order layout", async () => {
  const order = {
    id: "SO-2026-0001-BO3", customer_po: "PO-MIDWEST-2026-0013445-REV-A",
    customer_id: "C1", plant_id: "US01-01", currency: "USD", status: "confirmed",
    delivery_block: "Customer requested hold", order_date: "2026-12-13", requested_date: "2026-12-29",
    lines: [{ line_no: 1, item_id: "VALVE", qty_ordered: "4", qty_shipped: "0", unit: "ea", unit_price: "540" }],
  };
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (path.endsWith("/master/sales-orders")) return ok({ items: [{ id: order.id, data: order }] });
    if (path.endsWith("/master/customers")) return ok({ items: [{ id: "C1", data: { name: "Badger Fluid Power Distribution LLC" } }] });
    if (path.endsWith("/readiness-summary")) return ok({
      by_order: { [order.id]: { can_ship: false, error_count: 1, warning_count: 0, top_blocker_title: "Order on hold" } },
      open_orders: 1, ready_to_ship: 0, needs_attention: 1, open_order_value: "2160",
    });
    return ok({ items: [], quotes: [], families: [], positions: [], members: [], escalations: [] });
  });
  renderLive("midwest", "enterprise_mfg", <SalesCpqView />, { capabilities: { can_write_sales: true, can_post_stock: false } });
  for (const prefix of ["so-row-", "so-mobile-card-"]) {
    const item = within(await screen.findByTestId(prefix + order.id));
    expect(item.getByText(order.id)).toBeInTheDocument();
    expect(item.getByText(new RegExp(order.customer_po))).toBeInTheDocument();
    expect(item.getByText("$2,160.00")).toBeInTheDocument();
    expect(item.getByRole("button", { name: "Resolve" })).toBeEnabled();
    const more = item.getByRole("button", { name: "Actions for " + order.id });
    fireEvent.click(more);
    expect(item.getByRole("menuitem", { name: "Reschedule" })).toBeEnabled();
    expect(item.queryByRole("menuitem", { name: /^Ship/ })).not.toBeInTheDocument();
    fireEvent.click(more);
  }
});

it("exports the order status and each delivery’s own holds on a split order", async () => {
  const part = { item_id: "VALVE", unit: "ea", unit_price: "590", qty_shipped: "0" };
  const order = {
    id: "SO1", company: "US01", customer_id: "C1", plant_id: "P100", currency: "USD",
    status: "confirmed", order_date: "2026-12-13", requested_date: "2026-12-29",
    lines: [
      { ...part, line_no: 1, qty_ordered: "26", requested_date: "2026-12-29" },
      { ...part, line_no: 2, qty_ordered: "4", requested_date: "2027-01-05" },
    ],
  };
  const readiness = {
    can_ship: false, error_count: 3, scheduled_count: 1, warning_count: 0,
    top_blocker_title: "4 short by Jan 5",
    shipment_holds: [
      { line_no: 2, title: "4 short by Jan 5" },
      { line_no: null, title: "Account review" },
      { line_no: 1, title: "In production", scheduled_for: "2026-12-21" },
    ],
  };
  const download = vi.spyOn(format, "triggerBlobDownload").mockImplementation(() => {});
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (path.endsWith("/master/sales-orders")) return ok({ items: [{ id: order.id, data: order }] });
    if (path.endsWith("/readiness-summary")) return ok({
      by_order: { SO1: readiness }, open_orders: 1, ready_to_ship: 0, needs_attention: 1, open_order_value: "17700",
    });
    return ok({ items: [], quotes: [], families: [], positions: [], members: [], escalations: [] });
  });
  renderLive("midwest", "enterprise_mfg", <SalesCpqView />);
  const card = await screen.findByTestId("so-mobile-card-SO1");
  expect(card).toHaveTextContent("Dec 29, 2026 · Jan 5, 2027");
  await waitFor(() => expect(card).toHaveTextContent("Blocked"));
  fireEvent.click(screen.getByTestId("sales-export-open-orders"));
  const [headers, first, second] = await exportedLines(download.mock.calls[0][0]);
  expect(headers).toContain("Order hold,Line hold");
  expect(first).toContain("2026-12-29,P100,Blocked,1");
  expect(first).toContain("Account review,Awaiting stock due 2026-12-21");
  expect(first).not.toContain("4 short");
  expect(second).toContain("2027-01-05,P100,Blocked,2");
  expect(second).toContain("Account review,4 short by Jan 5");
});

it("uses scheduled production for the escalation and exports only outstanding sales lines", async () => {
  const order = {
    id: "SO-MH-8001", customer_id: "C1", customer_po: "=1+1", plant_id: "P100", currency: "USD",
    status: "confirmed", order_date: "2026-12-13", requested_date: "2026-12-29",
    lines: [
      { line_no: 1, item_id: "VALVE", description: "Valve, hydraulic", qty_ordered: "30", qty_shipped: "0", unit: "ea", unit_price: "590" },
      { line_no: 2, item_id: "OTHER", description: "Already shipped", qty_ordered: "1", qty_shipped: "1", unit: "ea", unit_price: "50" },
    ],
  };
  const download = vi.spyOn(format, "triggerBlobDownload").mockImplementation(() => {});
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (path.endsWith("/master/customers")) return ok({ items: [{ id: "C1", data: { id: "C1", name: "Northstar" } }] });
    if (path.endsWith("/master/sales-orders")) return ok({ items: [
      { id: order.id, data: order },
      { id: "SO-DONE", data: { ...order, id: "SO-DONE", status: "closed" } },
    ] });
    if (path.endsWith("/diagnostics")) return ok({
      order, can_ship: false, error_count: 1, warning_count: 0,
      line_availability: [{
        line_no: 1, qty_open: "30", available: "14", shortfall: "16", status: "partial", short_by_date: "4",
        expected_receipts: [{ id: "WO-MH-3001", qty: "12", remaining_qty: "12", due_date: "2026-12-21" }],
      }],
      blockers: [{
        code: "STOCK_PARTIAL_SHORTAGE", severity: "error", department: "Operations", target_id: "VALVE",
        line_no: 1, title: "VALVE · 4 ea short by Dec 29",
        detail: "Line 1 needs 30 ea by Dec 29. P100 has 14 available now and 12 in production for this line (WO-MH-3001 · 12 due Dec 21).",
        suggested_action: "Can Operations source the remaining 4 ea by Dec 29 or confirm a later ship date?",
      }],
    });
    return ok({ items: [], quotes: [], families: [], positions: [], members: [], escalations: [] });
  });
  renderLive("midwest", "enterprise_mfg", <SalesCpqView />, { capabilities: { can_write_sales: true } });
  fireEvent.click(await screen.findByTestId("sales-export-open-orders"));
  const [blob, name] = download.mock.calls[0];
  expect(name).toMatch(/^open-sales-orders-US01-/);
  const csv = (await exportedLines(blob)).join("\n");
  expect(csv).toContain("SO-MH-8001,Northstar,'=1+1");
  expect(csv).toContain('"Valve, hydraulic",30,0,30,ea,590,17700.00,USD');
  expect(csv).not.toMatch(/SO-DONE|Already shipped/);
  fireEvent.click(screen.getByTestId("so-mobile-card-SO-MH-8001"));
  const issue = await screen.findByTestId("so-blocker-STOCK_PARTIAL_SHORTAGE");
  expect(issue).toHaveTextContent("4 ea short");
  fireEvent.click(within(issue).getByText(/Split line/));
  const retained = screen.getByTestId("rescue-ship-now-input");
  expect(retained).toHaveValue(26);
  expect(screen.getByTestId("rescue-bo-date-input")).toHaveValue("2026-12-29");
  const destination = screen.getByLabelText("Put the remaining 4 ea on");
  expect(destination).toHaveDisplayValue("A new line on SO-MH-8001");
  fireEvent.change(destination, { target: { value: "separate" } });
  expect(screen.getByTestId("so-line-rescue-submit-btn")).toHaveTextContent("Create backorder");
  fireEvent.change(retained, { target: { value: "30" } });
  expect(screen.getByTestId("so-line-rescue-submit-btn")).toBeDisabled();
  fireEvent.click(within(retained.closest('[role="dialog"]') as HTMLElement).getByRole("button", { name: "Cancel" }));
  fireEvent.click(within(issue).getByRole("button", { name: "Log escalation" }));
  expect(screen.getByTestId("so-esc-dept-select")).toHaveValue("operations");
  const draft = (screen.getByTestId("so-esc-summary-input") as HTMLTextAreaElement).value;
  expect(draft).toMatch(/14 available now and 12 in production.*WO-MH-3001.*remaining 4 ea/);
  expect(draft).not.toContain("16");
});

it("shows the on-hand, incoming and earlier-order quantities for Northstar's availability check", async () => {
  const stock = salesSample.stock;
  vi.spyOn(globalThis, "fetch").mockImplementation(async () => ok(stock));
  const noop = () => {};
  renderLive("midwest", "enterprise_mfg", (
    <SalesAtpModal open onClose={noop} tenant="midwest" company={stock.company} isLiveServerConnected
      initial={{ salesOrderId: salesSample.diagnostics.order.id, partId: stock.part_id,
        qtyRequested: stock.qty_requested, requestedPlant: stock.requested_plant, requestedDate: stock.requested_date }}
      items={[]} plants={[]} onOpenApprovals={noop} onToast={noop} onError={noop} />
  ));
  expect(await screen.findByTestId("atp-promised-date")).toHaveTextContent("Short 4 · 26 of 30 covered by Dec 21");
  const plant = screen.getByRole("row", { name: /^P100 Requested/ });
  expect(plant.querySelector('[data-label="On hand"]')).toHaveTextContent(/^14$/);
  expect(plant.querySelector('[data-label="Held for"]')).toHaveTextContent(/^0 for earlier sales orders$/);
  expect(plant.querySelector('[data-label="Incoming"]')).toHaveTextContent(/^12$/);
  const receipt = within(screen.getByTestId("atp-scheduled-receipts-table")).getByRole("row", { name: /^WO-MH-3001/ });
  expect(receipt.querySelector('[data-label="Incoming"]')).toHaveTextContent(/^12$/);
  expect(receipt.querySelector('[data-label="Available on arrival"]')).toHaveTextContent(/^12$/);
  expect(receipt.querySelector('[data-label="Expected"]')).toHaveTextContent(/Dec 21/);
});

it("distinguishes stock for earlier orders from the quantity free for a separate backorder", async () => {
  vi.spyOn(globalThis, "fetch").mockImplementation(async (_, init) => {
    const body = JSON.parse(String(init?.body ?? "{}"));
    expect(body.sales_order_id).toBe("SO1-BO1");
    return ok({
      ...body, promised_date: null, local_available: "0", qty_requested: "4", promised_qty: "0",
      shortage_qty: "4", can_promise_on_time: false, legs: [],
      plant_stocks: [
        { plant: "P100", on_hand: "14", earlier_demand: "14", available: "0", incoming_qty: "12", scheduled_receipt_qty: "0" },
        { plant: "P200", on_hand: "0", available: "0" },
      ],
      scheduled_receipts: [{ id: "STO1", source: "stock_transfer_order", plant: "P100", open_qty: "12", qty: "0", due_date: "2027-01-12" }],
    });
  });
  const noop = () => {};
  renderLive("midwest", "enterprise_mfg", (
    <SalesAtpModal open onClose={noop} tenant="midwest" company="MH01" isLiveServerConnected
      initial={{ salesOrderId: "SO1-BO1", partId: "VALVE", qtyRequested: "4", requestedPlant: "P100", requestedDate: "2027-01-12" }}
      items={[]} plants={[]} onOpenApprovals={noop} onToast={noop} onError={noop} />
  ));
  const result = await screen.findByTestId("atp-verdict-banner");
  expect(result).toHaveTextContent("Short 4 · 0 of 4 covered");
  expect(result).toHaveTextContent("14 on hand at P100 · 14 needed for earlier orders · 0 available now");
  expect(screen.getByText("0 free")).toBeVisible();
  const otherPlant = screen.getByRole("row", { name: /^P200/ });
  expect(otherPlant.querySelector('[data-label="Held for"]')).toHaveTextContent(/^—$/);
  expect(otherPlant.querySelector('[data-label="Incoming"]')).toHaveTextContent(/^—$/);
  const incoming = within(screen.getByTestId("atp-scheduled-receipts-table"));
  expect(incoming.getByRole("columnheader", { name: "Available on arrival" })).toBeVisible();
  expect(incoming.getByRole("cell", { name: "12" })).toBeVisible();
  expect(incoming.getByRole("cell", { name: "0" })).toBeVisible();
});

it.each([1, 2])("counts each incoming valve once when line %i is due first", async (earlier) => {
  const later = earlier === 1 ? 2 : 1;
  const line = { item_id: "VALVE", description: "Valve", qty_shipped: "0", unit: "ea", unit_price: "590" };
  const order = {
    id: "SO1", customer_id: "C1", plant_id: "P100", currency: "USD",
    status: "confirmed", order_date: "2026-12-13", requested_date: "2026-12-29",
    lines: [
      { ...line, line_no: earlier, qty_ordered: "26" },
      { ...line, line_no: later, qty_ordered: "4", requested_date: "2027-01-12" },
    ].sort((a, b) => a.line_no - b.line_no),
  };
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (path.endsWith("/master/sales-orders")) return ok({ items: [{ id: order.id, data: order }] });
    if (path.endsWith("/diagnostics")) return ok({
      order, can_ship: false, error_count: 2, warning_count: 0,
      line_availability: [
        {
          line_no: earlier, qty_open: "26", available: "14", shortfall: "12", status: "partial", short_by_date: "0",
          expected_receipts: [{ id: "WO1", qty: "12", remaining_qty: "12", due_date: "2026-12-21" }],
        },
        { line_no: later, qty_open: "4", available: "0", shortfall: "4", status: "short" },
      ],
      blockers: ["STOCK_PARTIAL_SHORTAGE", "STOCK_SHORTAGE"].map((code, i) => ({
        code, severity: "error", department: "Operations", target_id: "VALVE",
        line_no: i === 0 ? earlier : later, scheduled_for: i === 0 ? "2026-12-21" : undefined,
        title: i === 0 ? "VALVE · Awaiting stock" : "VALVE · 4 ea short by Jan 12",
        detail: i === 0 ? "14 available now and 12 in production for this line (WO1 · 12 due Dec 21)" : "0 available now.",
        suggested_action: "Review",
      })),
    });
    return ok({ items: [], quotes: [], families: [], positions: [], members: [], escalations: [] });
  });
  renderLive("midwest", "enterprise_mfg", <SalesCpqView />, { capabilities: { can_write_sales: true } });
  fireEvent.click(await screen.findByTestId("so-mobile-card-SO1"));
  const first = await screen.findByTestId("so-blocker-STOCK_PARTIAL_SHORTAGE");
  const second = await screen.findByTestId("so-blocker-STOCK_SHORTAGE");
  expect(first).toHaveTextContent("14 available now and 12 in production");
  expect(first).toHaveTextContent("Scheduled");
  expect(first).not.toHaveTextContent("Blocker");
  expect(screen.getByTestId("sales-order-detail-panel")).toHaveTextContent("1 blocker");
  expect(second).toHaveTextContent("4 ea short");
  expect(second).not.toHaveTextContent("WO1");
  fireEvent.click(within(second).getByText(/Check other plants/));
  expect(await screen.findByTestId("atp-qty-input")).toHaveValue(4);
  expect(screen.getByTestId("sales-atp-modal")).toHaveTextContent(`Line ${later} · SO1`);
  expect(screen.getByTestId("atp-date-input")).toHaveValue("2027-01-12");
});

it("distinguishes scheduled supply from stock on hand while retaining the open escalation", async () => {
  const order = {
    id: "SO1", customer_id: "C1", plant_id: "P100", currency: "USD",
    status: "confirmed", order_date: "2026-12-13", requested_date: "2026-12-29",
    lines: [{
      line_no: 1, item_id: "VALVE", description: "Valve", qty_ordered: "30", qty_shipped: "0", unit: "ea", unit_price: "590",
    }],
  };
  const status = {
    can_ship: false, error_count: 1, warning_count: 0,
    top_blocker_code: "STOCK_PARTIAL_SHORTAGE", awaiting_production_until: "2026-12-21",
  };
  const escalation = { id: "ESC1", entity_id: "SO1", status: "open", department: "Operations", title: "Expedite valves" };
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (path.endsWith("/master/sales-orders")) return ok({ items: [{ id: order.id, data: order }] });
    if (path.endsWith("/readiness-summary")) return ok({
      by_order: { SO1: status }, open_orders: 1, ready_to_ship: 0, needs_attention: 1, open_order_value: "17700",
    });
    if (path.endsWith("/diagnostics")) return ok({
      order, ...status,
      line_availability: [{
        line_no: 1, qty_open: "30", available: "14", shortfall: "16", short_by_date: "0", status: "partial",
        expected_receipts: [
          { id: "RUSH", qty: "14", remaining_qty: "14", due_date: "2026-12-18" },
          { id: "WO1", qty: "2", remaining_qty: "12", due_date: "2026-12-21" },
        ],
      }],
      blockers: [{
        code: "STOCK_PARTIAL_SHORTAGE", severity: "error", department: "Operations", target_id: "VALVE",
        line_no: 1, scheduled_for: "2026-12-21", title: "VALVE · Awaiting stock",
        detail: "14 available now and 16 in production for this line (RUSH · 14 due Dec 18, WO1 · 2 of 12 due Dec 21).",
      }],
    });
    return ok({ items: [], quotes: [], families: [], positions: [], members: [], escalations: [escalation] });
  });
  renderLive("midwest", "enterprise_mfg", <SalesCpqView />, {
    capabilities: { can_write_sales: true, can_post_stock: true },
  });
  const row = await screen.findByTestId("so-row-awaiting-badge-SO1");
  expect(row).toHaveTextContent("Awaiting stock");
  expect(row.closest("tr")).toHaveTextContent("Escalated");
  const card = await screen.findByTestId("so-mobile-card-SO1");
  expect(card).toHaveTextContent("Production due Dec 21");
  expect(card).not.toHaveTextContent(/Blocked|Ready to ship/);
  expect(screen.queryByText("1 blocked")).toBeNull();
  fireEvent.click(card);
  const issue = await screen.findByTestId("so-blocker-STOCK_PARTIAL_SHORTAGE");
  expect(issue).toHaveTextContent("14 available now");
  expect(issue).toHaveTextContent("2 of 12 due Dec 21");
  expect(screen.getByTestId("so-action-next-step")).toHaveTextContent("Track production");
  expect(screen.queryByTestId("so-action-ship")).toBeNull();
});

async function openShipment(lines: Partial<SalesOrderLineRecord>[] = [{}]) {
  const order = {
    id: "SO1", customer_id: "C1", plant_id: "P100", currency: "USD",
    status: "confirmed", order_date: "2026-12-13", requested_date: "2026-12-29",
    lines: lines.map((line, index) => ({
      line_no: index + 1, item_id: "VALVE", description: "Valve", qty_ordered: "14",
      qty_shipped: "0", unit: "ea", unit_price: "590", ...line,
    })),
  };
  const status = { can_ship: true, error_count: 0, warning_count: 0 };
  const stock = {
    plant: "P100", storage_location: "WH-MKE", part_id: "VALVE", bucket: { kind: "unrestricted" },
    lot_id: "LOT-VLV-2601", available: "14",
  };
  const posted: ShipSalesOrderRequest[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (path.endsWith("/master/sales-orders")) return ok({ items: [{ id: order.id, data: order }] });
    if (path.endsWith("/readiness-summary")) return ok({
      by_order: { SO1: status }, open_orders: 1, ready_to_ship: 1, needs_attention: 0, open_order_value: "8260",
    });
    if (path.endsWith("/diagnostics")) return ok({ order, ...status, line_availability: [], blockers: [] });
    if (path.endsWith("/ledger/stock")) return ok({
      positions: [
        stock,
        { ...stock, plant: "P200", lot_id: "OTHER-PLANT" },
        { ...stock, part_id: "PUMP", lot_id: "OTHER-PART" },
        { ...stock, part_id: "PUMP", storage_location: "ANNEX", lot_id: "LOT-PUMP", available: "20" },
        { ...stock, plant: "P200", storage_location: "ANNEX", lot_id: "LOT-P200", available: "20" },
        { ...stock, storage_location: "ANNEX", bucket: { kind: "project_q_stock", wbs_id: "P2" }, lot_id: "LOT-P2" },
        { ...stock, bucket: { kind: "quarantine" }, lot_id: "HELD" },
        { ...stock, bucket: { kind: "project_q_stock", wbs_id: "P1" }, lot_id: "PROJECT" },
        { ...stock, lot_id: "RESERVED", available: "0" },
        { ...stock, storage_location: "ANNEX", lot_id: "LOT-A", available: "4" },
        { ...stock, storage_location: "ANNEX", lot_id: null, available: "3" },
      ],
    });
    if (path.endsWith("/ship")) {
      posted.push(JSON.parse(String(init?.body)));
      return ok({});
    }
    return ok({ items: [], quotes: [], families: [], positions: [], members: [], escalations: [] });
  });
  renderLive("midwest", "enterprise_mfg", <SalesCpqView />, {
    capabilities: { can_write_sales: true, can_post_stock: true },
  });
  fireEvent.click(await screen.findByTestId("so-mobile-card-SO1"));
  fireEvent.click(await screen.findByTestId("so-action-ship"));
  await screen.findByLabelText(/Lot for line 1/);
  return posted;
}

it("ships from the chosen warehouse lot and never selects it on the operator’s behalf", async () => {
  const posted = await openShipment();
  const drawer = within(screen.getByTestId("ship-sales-order-drawer"));
  expect(drawer.queryByLabelText(/Default Storage Location/i)).toBeNull();
  expect(drawer.getAllByRole("combobox")).toHaveLength(2);
  const line = within(drawer.getByRole("region", { name: "Line 1 · VALVE" }));
  const lot = line.getByLabelText(/Lot for line 1/);
  expect(lot).toHaveValue("");
  expect(within(lot).getAllByRole("option").map((o) => o.textContent)).toEqual([
    "Choose a lot", "LOT-VLV-2601 · 14 ea",
  ]);
  fireEvent.click(screen.getByTestId("ship-so-submit-btn"));
  expect(screen.getByTestId("ship-order-error-banner")).toHaveTextContent("Choose a lot for VALVE on line 1");
  expect(posted).toHaveLength(0);
  fireEvent.change(lot, { target: { value: "LOT-VLV-2601" } });
  const warehouse = screen.getByTestId("ship-line-sloc-1");
  fireEvent.change(warehouse, { target: { value: "ANNEX" } });
  expect(lot).toHaveValue("");
  expect(lot).toHaveTextContent("LOT-A");
  expect(lot).not.toHaveTextContent("LOT-VLV-2601");
  const quantity = line.getByRole("spinbutton");
  fireEvent.change(quantity, { target: { value: "3" } });
  expect(lot).toHaveTextContent("No lot · 3 ea");
  fireEvent.change(warehouse, { target: { value: "WH-MKE" } });
  expect(lot).toHaveValue("");
  fireEvent.change(quantity, { target: { value: "14" } });
  fireEvent.change(lot, { target: { value: "LOT-VLV-2601" } });
  fireEvent.click(screen.getByTestId("ship-so-submit-btn"));
  await waitFor(() => expect(posted).toHaveLength(1));
  expect(posted[0].storage_location).toBe("WH-MKE");
  expect(posted[0].lines).toEqual([
    { line_no: 1, storage_location: "WH-MKE", quantity_shipped: "14", lot_id: "LOT-VLV-2601" },
  ]);
});

it("applies a warehouse to eligible lines at its plant and clears only their lot choices", async () => {
  const posted = await openShipment([
    {},
    { item_id: "PUMP", description: "Pump", qty_ordered: "8", qty_shipped: "2" },
    { configuration_json: { fulfillment_plant_id: "P200" } },
    { wbs_id: "P2" },
  ]);
  const lot = (n: number) => screen.getByLabelText(`Lot for line ${n}`);
  const warehouse = (n: number) => screen.getByTestId(`ship-line-sloc-${n}`);
  const qty = (n: number) => screen.getByLabelText(`Ship now for line ${n} (ea)`);
  expect(screen.getByTestId("ship-mixed-plant-banner")).toBeVisible();
  expect(screen.getByTestId("ship-line-plant-3")).toHaveTextContent("P200");
  expect(screen.getByTestId("ship-line-plant-4")).toHaveTextContent("Project P2");
  expect(lot(4)).not.toHaveTextContent("LOT-A");
  expect(qty(2)).toHaveValue(6);
  ["LOT-VLV-2601", "LOT-PUMP", "LOT-P200", "LOT-P2"].forEach((value, index) => {
    fireEvent.change(lot(index + 1), { target: { value } });
  });
  fireEvent.click(screen.getByRole("button", { name: "Use WH-MKE for line 2" }));
  expect(warehouse(2)).toHaveValue("WH-MKE");
  expect(lot(2)).toHaveValue("");
  expect(lot(1)).toHaveValue("LOT-VLV-2601");
  expect(warehouse(3)).toHaveValue("ANNEX");
  expect(lot(3)).toHaveValue("LOT-P200");
  expect(warehouse(4)).toHaveValue("ANNEX");
  expect(lot(4)).toHaveValue("LOT-P2");
  fireEvent.change(lot(2), { target: { value: "OTHER-PART" } });
  fireEvent.change(qty(1), { target: { value: "0" } });
  fireEvent.change(qty(3), { target: { value: "3" } });
  fireEvent.click(screen.getByTestId("ship-so-submit-btn"));
  await waitFor(() => expect(posted).toHaveLength(1));
  expect(posted[0]).not.toHaveProperty("storage_location");
  expect(posted[0].lines).toEqual([
    { line_no: 2, storage_location: "WH-MKE", quantity_shipped: "6", lot_id: "OTHER-PART" },
    { line_no: 3, storage_location: "ANNEX", quantity_shipped: "3", lot_id: "LOT-P200" },
    { line_no: 4, storage_location: "ANNEX", quantity_shipped: "14", lot_id: "LOT-P2" },
  ]);
});

it("uses the warehouse of the lines actually shipping even when the first line is skipped", async () => {
  const posted = await openShipment([{}, { qty_ordered: "3" }]);
  fireEvent.change(screen.getByLabelText(/Ship now for line 1/), { target: { value: "0" } });
  fireEvent.change(screen.getByTestId("ship-line-sloc-2"), { target: { value: "ANNEX" } });
  fireEvent.click(screen.getByTestId("ship-so-submit-btn"));
  await waitFor(() => expect(posted).toHaveLength(1));
  expect(posted[0].storage_location).toBe("ANNEX");
  expect(posted[0].lines).toEqual([{ line_no: 2, storage_location: "ANNEX", quantity_shipped: "3" }]);
});

async function bookedOrder(status: "scheduled" | "completed" | "cancelled") {
  const line = {
    line_no: 20, item_id: "LABOR", description: "Install the lights", qty_ordered: "8", qty_shipped: "0",
    unit: "hr", unit_price: "95", configuration_json: { service_visit_id: "101" },
  };
  const order = {
    id: "SO1", customer_id: "C1", plant_id: "P100", currency: "USD", status: status === "cancelled" ? "cancelled" : "confirmed",
    order_date: "2026-12-13", requested_date: "2026-12-29", lines: [line],
  };
  const readiness = { can_ship: status === "completed", error_count: status === "completed" ? 0 : 1, warning_count: 0 };
  const job = {
    name: line.description, customer: "June Moreno", total: "760", issues: [],
    lines: [{ quantity: "8", unit_price: "95", description: line.description }],
    visit: { visit_id: "101", status, visit_date: "2026-12-16", crew_id: "East crew",
      appointment: { sales_line: { order_id: order.id, line_no: line.line_no, unit: line.unit } } },
  };
  vi.spyOn(globalThis, "fetch").mockImplementation(async input => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (path.endsWith("/master/sales-orders")) return ok({ items: [{ id: order.id, data: order }] });
    if (path.endsWith("/master/customers")) return ok({ items: [{ id: "C1", data: { id: "C1", name: job.customer, currency: "USD" } }] });
    if (path.endsWith("/master/items")) return ok({ items: [{ id: "LABOR", data: { id: "LABOR", name: line.description, kind: "service", unit: "hr" } }] });
    if (path.endsWith("/issues/projects")) return jsonResp([]);
    if (path.endsWith("/books.service.jobs.list")) return jsonResp([job]);
    if (path.endsWith("/readiness-summary")) return ok({ by_order: { SO1: readiness }, open_orders: 1, open_order_value: "760" });
    if (path.endsWith("/diagnostics")) return ok({ order, ...readiness, line_availability: [], blockers: [] });
    return ok({ items: [], quotes: [], families: [], positions: [], members: [], escalations: [] });
  });
  const orders = renderLive("midwest", "enterprise_mfg", <SalesCpqView />, {
    capabilities: { can_write_sales: true, can_post_stock: true },
  });
  fireEvent.click(await screen.findByTestId("so-mobile-card-SO1"));
  const service = await screen.findByRole("region", { name: "Service work" });
  await waitFor(() => expect(service).toHaveTextContent("East crew"));
  expect(service).toHaveTextContent("8 hr × $95.00 · $760.00");
  return orders;
}

it("keeps booked labor tied to its rate and customer when Sales edits payment terms", async () => {
  await bookedOrder("scheduled");
  fireEvent.click(await screen.findByTestId("so-action-edit"));
  expect(await screen.findByTestId("so-modal-customer-select")).toBeDisabled();
  expect(screen.getByLabelText("Fulfillment Plant")).toBeDisabled();
  expect(screen.getByLabelText("Remove line 1")).toBeDisabled();
  expect(screen.getByText("Job 101 · Agreed work")).toBeVisible();
  expect(screen.queryByTestId("so-line-qty-0")).toBeNull();
  expect(screen.queryByTestId("so-line-price-0")).toBeNull();
  expect(screen.getByLabelText("Payment Terms (Days)")).toBeEnabled();
});

it.each(["scheduled", "completed"] as const)("shows the booked crew before cancellation and protects completed work (%s)", async status => {
  await bookedOrder(status);
  fireEvent.click(screen.getByRole("button", { name: "More actions for SO1" }));
  fireEvent.click(await screen.findByTestId("so-action-cancel"));
  const drawer = await screen.findByTestId("so-cancel-drawer");
  expect(drawer).toHaveTextContent("Job 101 · Install the lights");
  expect(drawer).toHaveTextContent("East crew");
  const confirm = within(drawer).getByTestId("so-cancel-confirm-btn");
  if (status === "scheduled") await waitFor(() => expect(confirm).toBeEnabled());
  else {
    expect(drawer).toHaveTextContent("Work is already complete");
    expect(confirm).toBeDisabled();
  }
});

it("opens the cancelled appointment from its order even when no visits are upcoming", async () => {
  const orders = await bookedOrder("cancelled");
  const service = screen.getByRole("region", { name: "Service work" });
  fireEvent.click(within(service).getByRole("button", { name: "Job 101" }));
  orders.unmount();
  renderLive("midwest", "enterprise_mfg", <StrictMode><JobsView /></StrictMode>);
  expect(await screen.findByText("Order cancelled")).toBeVisible();
  expect(screen.getByRole("button", { name: "All jobs" })).toHaveAttribute("aria-pressed", "true");
  expect(screen.queryByRole("button", { name: "Edit visit" })).toBeNull();
});

async function completedVisit(invoiceIds?: string[]) {
  const appointment = { sales_line: { order_id: "SO1", line_no: 20, unit: "hr" } };
  const job = {
    name: "Install the lights", customer: "June Moreno", subtotal: "760", currency: "USD", issues: [],
    lines: [{ quantity: "8", unit_price: "95", description: "Installation" }],
    visit: { visit_id: "101", status: "completed", visit_date: "2026-12-16", crew_id: "East crew", appointment },
  };
  vi.spyOn(globalThis, "fetch").mockImplementation(async input => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (path.endsWith("/issues/projects")) return jsonResp([]);
    if (path.endsWith("/books.service.jobs.list")) return jsonResp([job]);
    if (path.endsWith("/sales/orders/SO1/margin")) return ok({
      lines: [{ line_no: 20, unbilled: "0", billing: invoiceIds ? { delivered: "8", invoice_ids: invoiceIds } : undefined }],
      entries: [
        { kind: "invoice", reference: "MATERIALS", date: "2026-12-12" },
        { kind: "receipt", reference: "DEP-1", date: "2026-12-16", amount: "300", detail: "MATERIALS" },
        { kind: "receipt", reference: "DEP-2", date: "2026-12-16", amount: "700", detail: "INV2" },
        { kind: "labor", reference: "Private timecard", amount: "360", date: "2026-12-13" },
        { kind: "invoice", reference: "INV2", date: "2026-12-16", amount: "1000",
          receivable: { total: "1050", open_amount: "300", due_date: "2027-01-16",
            credits: [{ amount: "50", reference: "CR3", date: "2026-12-17" }] } },
      ],
    });
    return ok({});
  });
  sessionStorage.setItem("bomcad.work.focusVisitId", "101");
  renderLive("midwest", "enterprise_mfg", <JobsView />, { capabilities: { can_read_all: true } });
  await screen.findByText("East crew", { selector: "dd" });
}

it("follows only the matching invoice and displays its posted balance and applied credits", async () => {
  await completedVisit(["INV2"]);
  const open = await screen.findByRole("button", { name: "Open invoice" });
  expect(screen.getByText(/Invoice total/)).toHaveTextContent("$1,050.00 · $300.00 open");
  expect(screen.getByText(/Credit CR3/)).toHaveTextContent("$50.00 applied");
  expect(screen.getByText(/Payment \$/)).toHaveTextContent("$700.00");
  expect(screen.queryByText(/MATERIALS|Private timecard|Review draft|Bill with the order/)).toBeNull();
  fireEvent.click(open);
  expect(sessionStorage.getItem("bomcad.books.focusInvoiceId")).toBe("INV2");
  expect(sessionStorage.getItem("bomcad.books.invoiceDate")).toBe("2026-12-16");
});

it("opens the order for review when an invoice cannot be tied to one appointment", async () => {
  await completedVisit();
  expect(await screen.findByText("Check billing on the order")).toBeVisible();
  expect(screen.queryByRole("button", { name: "Open invoice" })).toBeNull();
  expect(screen.queryByText(/INV2|MATERIALS|Private timecard/)).toBeNull();
});
