import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { OpenApiSchemas } from "../../api/client";
import { jsonResp, renderLive } from "../../test/liveView";
import type { SalesOrderRecord } from "../../types/domain";
import { todayIsoDate } from "../../lib/format";
import { OrderMargin } from "./OrderMargin";
import { bidBatch, orderBatch, unitDifference } from "./marginFacts";
import { sampleMargin } from "./sampleMargin";

afterEach(() => {
  cleanup();
  sessionStorage.clear();
  vi.restoreAllMocks();
});

const sale: SalesOrderRecord = {
  id: "SO-17", company: "US01", customer_id: "C1", customer_po: "D-84", order_date: "2026-04-02",
  plant_id: "MAIN", currency: "USD", status: "partially_shipped", payment_terms_days: 0,
  ship_to: { street: "1 Main", city: "Waukesha", state: "WI", postal_code: "53186", country_iso2: "US" },
  lines: [{line_no: 1, description: "Valve", item_id: "V1", unit: "ea", qty_ordered: "10", qty_shipped: "6", unit_price: "50.00",
    configuration_json: { quote_id: "Q1", estimated_unit_cost: "27.50" }}],
};

const view: OpenApiSchemas["OrderMargin"] = {
  version: 1, customer_name: "Northstar", can_edit: true, can_invoice: true,
  materials_only: false, order_value: "500", estimated_cost: "275", estimated_margin: "225",
  delivered_value: "300", delivered_estimate: "135", invoiced: "100", credits: "0",
  goods_cost: "152", return_cost_change: "0", additional_cost: "0",
  lines: [{line_no: 1, estimated_unit_cost: "27.50", unbilled: "4", uncosted: "0"}], gaps: [], available: [],
  entries: [
    {kind: "shipment", reference: "SHP-7", date: "2026-04-03", detail: "V1 × 6", amount: "152"},
    {kind: "invoice", reference: "INV-1", date: "2026-04-04", detail: "V1 × 2", amount: "100", entry_id: "item"},
  ],
};

const ok = (data: unknown) => jsonResp({ok: true, data});

it("bills only the four remaining delivered valves and uses the order’s exact terms, customer, price and ship-to", async () => {
  const writes: Record<string, unknown>[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const body = JSON.parse(String(init?.body ?? "{}"));
    if (path.endsWith("/orders/SO-17/margin")) {
      if (init?.method !== "POST") return ok(view);
      writes.push(body);
      return ok({...view, version: 2, can_invoice: false, invoiced: "300", contribution: "148",
        lines: [{...view.lines[0], unbilled: "0"}],
        entries: [...view.entries, {kind: "invoice", reference: body.document_id, amount: "200", date: "2026-04-06", detail: "V1 × 4"}],
      });
    }
    if (path.endsWith("/op/books.invoices.create")) writes.push(body);
    return ok({});
  });
  renderLive("midwest", "enterprise_mfg", <OrderMargin order={sale} />);
  fireEvent.click(await screen.findByRole("button", { name: "Invoice delivery" }));
  const drawer = within(await screen.findByTestId("create-invoice-drawer"));
  expect(drawer.getByText("4 × $50.00")).toBeInTheDocument();
  expect(drawer.queryByText(/27\.50|135\.00|152\.00|Q1/)).toBeNull();
  expect(drawer.getByLabelText("Due Date")).toHaveValue(todayIsoDate());
  fireEvent.click(drawer.getByTestId("submit-create-invoice-btn"));
  await waitFor(() => expect(writes).toHaveLength(2));
  expect(writes[0]).toMatchObject({
    company: "US01", customer_po: "D-84", invoice_id: "INV-SO-17-2", customer_id: "C1", ship_to_state: "WI", ship_to_city: "Waukesha",
    lines: [{part_id: "V1", quantity: "4", unit_price: "50.00"}],
  });
  expect(JSON.stringify(writes[0])).not.toMatch(/configuration|estimated_unit_cost|Q1/);
  expect(writes[1]).toEqual({company: "US01", expected_version: 1, action: "link", document_id: "INV-SO-17-2"});
  expect(await screen.findByText("+$13.00")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Invoice delivery" })).toBeNull();
  fireEvent.click(screen.getByRole("button", {name: "INV-SO-17-2"}));
  expect(sessionStorage.getItem("bomcad.books.focusInvoiceId")).toBe("INV-SO-17-2");
});

it("bills completed labor as a service alongside delivered goods and keeps the cost open", async () => {
  const writes: Record<string, unknown>[] = [];
  const order = { ...sale, lines: [...sale.lines, {
    line_no: 2, item_id: "INSTALL", description: "Installation", qty_ordered: "8", qty_shipped: "8", unit: "hr", unit_price: "95",
  }] };
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (path.endsWith("/orders/SO-17/margin")) return ok({
      ...view, lines: [...view.lines, {line_no: 2, unbilled: "8", uncosted: "8"}],
    });
    if (path.endsWith("/op/books.invoices.create")) writes.push(JSON.parse(String(init?.body)));
    return ok({});
  });
  renderLive("midwest", "enterprise_mfg", <OrderMargin order={order} kinds={new Map([["INSTALL", "service"]])}/>);
  expect(await screen.findByText(/Missing cost for 8 hr · Installation/)).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Invoice delivery" }));
  const drawer = within(await screen.findByTestId("create-invoice-drawer"));
  expect(drawer.getByText("Installation (hr)")).toBeVisible();
  fireEvent.click(drawer.getByTestId("submit-create-invoice-btn"));
  await waitFor(() => expect(writes[0]).toMatchObject({ lines: [
    {part_id: "V1", quantity: "4", is_service: false},
    {part_id: "INSTALL", quantity: "8", is_service: true, unit_price: "95"},
  ] }));
});

it("recovers a posted invoice whose order link is missing and shows missing goods cost separately", async () => {
  const invoice = {kind: "invoice", reference: "INV-SO-17-2", date: "2026-04-06", amount: "200", detail: "PO D-84"};
  const start = {...view, available: [invoice], lines: [{...view.lines[0], uncosted: "1"}]};
  const changes: Record<string, unknown>[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (_input, init) => {
    if (init?.method !== "POST") return ok(start);
    const body = JSON.parse(String(init.body));
    changes.push(body);
    const linked = {...start, version: 2, entries: [...start.entries, invoice], available: [],
      lines: [{...start.lines[0], unbilled: "0"}], can_invoice: false, invoiced: "300" };
    return body.action === "link" ? ok(linked) : ok({...linked, goods_cost: "183", contribution: "117", lines: [{...linked.lines[0], uncosted: "0"}]});
  });
  renderLive("midwest", "enterprise_mfg", <OrderMargin order={sale} />);
  fireEvent.click(await screen.findByRole("button", {name: "Link from Books"}));
  expect(screen.queryByText("Invoice delivery")).toBeNull();
  fireEvent.click(screen.getByRole("button", {name: "Link document"}));
  fireEvent.click(await screen.findByRole("button", {name: "Record cost"}));
  expect(screen.getByRole("combobox")).toHaveValue("goods-1");
  fireEvent.change(screen.getByLabelText("Total cost (USD)"), {target: {value: "31"}});
  fireEvent.change(screen.getByLabelText("Receipt or reference"), {target: {value: "Bill 8"}});
  fireEvent.click(screen.getByRole("button", {name: "Save cost"}));
  expect(await screen.findByText("-$18.00")).toBeInTheDocument();
  expect(changes[1]).toMatchObject({action: "record", amount: "31", category: "goods", line_no: 1, expected_version: 2});
});

it("keeps a browser delivery estimate apart from posted revenue and preserves an unknown cost", () => {
  const delivery = {id: "SHIP-1", date: "2026-04-02", lines: [{line_no: 1, qty: "6", unit_cost: "28"}]};
  const estimate = sampleMargin(sale, [delivery], []);
  expect(estimate).toMatchObject({delivered_value: "300", delivered_estimate: "135", invoiced: "0", goods_cost: "168", can_invoice: false});
  expect(estimate.contribution).toBeUndefined();
  const noBasis = sampleMargin({...sale, lines: [{...sale.lines[0], configuration_json: undefined}]}, [], []);
  expect(noBasis.estimated_margin).toBeUndefined();
  expect(noBasis.lines[0].uncosted).toBe("6");
});

it("compares the same customer’s earlier batch on shipped units and separates payments from contribution", async () => {
  const source: SalesOrderRecord = {...sale, id: "SO-16",
    lines: [{...sale.lines[0], unit_price: "70", qty_ordered: "4", qty_shipped: "4"}]};
  const current: SalesOrderRecord = {...sale, id: "SO-18", status: "shipped",
    lines: [{...sale.lines[0], unit_price: "75", qty_ordered: "8", qty_shipped: "8",
      configuration_json: {estimated_unit_cost: "27.50", repeat_order_id: source.id}}]};
  const currentView: typeof view = {
    ...view, can_invoice: false, order_value: "600", estimated_cost: "220", estimated_margin: "380",
    delivered_estimate: "380", delivered_value: "600", invoiced: "600", credits: "75", goods_cost: "236",
    return_cost_change: "-29.50", additional_cost: "18.25", contribution: "300.25",
    lines: [{line_no: 1, estimated_unit_cost: "27.50", unbilled: "0", uncosted: "0"}],
    entries: [
      {kind: "invoice", reference: "INV-18", date: "2026-04-08", detail: "8 valves", amount: "600"},
      {kind: "receipt", reference: "DEP-18", date: "2026-04-09", detail: "INV-18", amount: "630"},
      {kind: "refund", reference: "BANK-2", date: "2026-04-10", detail: "CR-18", amount: "-78.75"},
      {kind: "freight", reference: "UPS 4219", date: "2026-04-15", detail: "", amount: "18.25"},
    ],
  };
  const previous = {...currentView, order_value: "280", estimated_cost: "110", estimated_margin: "170",
    delivered_value: "280", delivered_estimate: "170", invoiced: "280", credits: "0", goods_cost: "118",
    return_cost_change: "0", additional_cost: "8", contribution: "154", entries: []};
  const calls: string[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async input => {
    const path = new URL(String(input), "http://localhost").pathname;
    calls.push(path);
    return ok(path.endsWith("/orders/SO-16/margin") ? previous : currentView);
  });
  const onOrder = vi.fn(), onQuote = vi.fn();
  renderLive("midwest", "enterprise_mfg", <OrderMargin order={current} history={{
    orders: [current, {...source, customer_id: "OTHER", id: "PRIVATE"}, {...source, id: "EU", currency: "EUR"}, source],
    quotes: [{id: "Q-11", source: "sales_quote", customerId: sale.customer_id, customerName: "Northstar",
      date: "2026-04-01", status: "declined", title: "Ten valves", totalDisplay: "$720.00", mode: "standard_lines",
      qtyOptions: [], lines: [{item_id: "V1", description: "Valve", line_no: 10, qty: "10", unit_price: "72", unit: "ea",
        configuration_json: {estimated_unit_cost: "29.50"}}]}], onOrder, onQuote,
  }}/>);
  expect(await screen.findByText("$551.25")).toBeVisible();
  expect(screen.getByText("Payment · DEP-18")).toBeVisible();
  expect(screen.getByText("Refund · BANK-2")).toBeVisible();
  expect(calls).toHaveLength(1);
  fireEvent.click(screen.getByRole("button", {name: "What changed?"}));
  const impact = screen.getByRole("group", {name: "Changes from estimate"});
  expect(impact).toHaveTextContent("−$16.00");
  expect(impact).toHaveTextContent("+$29.50");
  expect(impact).toHaveTextContent("−$18.25");
  expect(impact).not.toHaveTextContent("630");
  fireEvent.click(screen.getByRole("button", {name: "Compare orders and quotes"}));
  const section = within(screen.getByRole("region", {name: "Customer history"}));
  expect(await section.findByText(/−\$0.97 per shipped unit/)).toBeVisible();
  expect(section.getByText("$300.25")).toBeVisible();
  expect(section.getAllByRole("option")).toHaveLength(2);
  expect(calls).toHaveLength(2);
  fireEvent.click(section.getByRole("button", {name: "SO-16"}));
  expect(onOrder).toHaveBeenCalledWith("SO-16");
  fireEvent.change(section.getByLabelText("Compare with"), {target: {value: "bid/Q-11/0"}});
  expect(section.getByText("$425.00")).toBeVisible();
  expect(section.getByText("Quote only")).toBeVisible();
  expect(section.queryByText(/per shipped unit/)).toBeNull();
  fireEvent.click(section.getByRole("button", {name: "Q-11"}));
  expect(onQuote).toHaveBeenCalledWith("Q-11");
  expect(calls).toHaveLength(2);
});

it("does not infer profit for an unbilled shipment, an unmatched bid or a changed product", () => {
  const current = orderBatch(sale, view, false);
  expect(current).toMatchObject({status: "Unbilled", shipped: 6, expected: 135});
  expect(current.result).toBeUndefined();
  expect(unitDifference(current, {...current, result: 100})).toBeUndefined();
  const known = orderBatch(sale, {...view, contribution: "115.75"}, false);
  expect(unitDifference(known, {...known, product: "OTHER"})).toBeUndefined();
  expect(unitDifference(known, {...known, unit: "set"})).toBeUndefined();
  const quote = {
    id: "QT-17", source: "sales_quote" as const, customerId: sale.customer_id, customerName: "Northstar",
    date: "2026-04-01", status: "sent", title: "Valve kits", totalDisplay: "$720.00", mode: "standard_lines" as const,
    qtyOptions: [], lines: [{item_id: "V1", description: "Valve", line_no: 10, qty: "10", unit_price: "72", unit: "ea"}],
  };
  expect(bidBatch(quote).estimate).toBeUndefined();
  const tier = bidBatch(quote, {qty: "25", unitPrice: "57", setupFee: "63", totalPrice: "1488"});
  expect(tier).toMatchObject({sale: 1488, count: 25, setup: 63, price: 57});
  expect(tier.result).toBeUndefined();
});
