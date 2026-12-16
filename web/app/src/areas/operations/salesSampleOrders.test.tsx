import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { loadBrowserRecords } from "../../data/browserRecords";
import { formatShortDate, todayIsoDate } from "../../lib/format";
import { dayAfter } from "../issues/visitDates";
import { sampleCompanies } from "../../lib/studios";
import { AppStateProvider } from "../../state/AppStateContext";
import { InventoryRemnantsView } from "./InventoryRemnantsView";
import { SalesCpqView } from "./SalesCpqView";
import { checkSampleStock, saveSampleOrder } from "./SalesSampleOrders";
import type { SalesOrderRecord } from "../../types/domain";

vi.mock("../../lib/browserSample", async (original) => ({
  ...await original<typeof import("../../lib/browserSample")>(), inBrowserSample: true,
}));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  sessionStorage.clear();
  window.history.replaceState(null, "", "/");
});

const {slug, code} = sampleCompanies.enterprise_mfg;
const click = (id: string) => fireEvent.click(screen.getByTestId(id));
const fill = (field: string, value: string) => fireEvent.change(screen.getByLabelText(field), {target: {value}});
function firstOrder(client: QueryClient) {
  return client.getQueryData<{items: {data: SalesOrderRecord}[]}>(["master-sales-orders", slug])!.items[0].data;
}

function visit(client: QueryClient, page: "orders" | "quotes" | "inventory") {
  cleanup();
  window.history.replaceState(null, "", "/try/?studio=" + (page === "inventory" ? "bom" : "sales") + "&start=" + page);
  render(<QueryClientProvider client={client}><AppStateProvider>
    {page === "inventory" ? <InventoryRemnantsView section="stock" /> : <SalesCpqView workspace={page} />}
  </AppStateProvider></QueryClientProvider>);
}

it("keeps the amount due and pickup date together from the trial list to the receipt, including a tax change", async () => {
  const fetch = vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected network call"));
  const client = new QueryClient();
  loadBrowserRecords(client);
  const {slug, code} = sampleCompanies.smb_general;
  const pickup = todayIsoDate(3);
  client.setQueryData(["master-customers-cpq", slug], {
    items: [{ id: "NELL", data: { id: "NELL", company: code, name: "Nell Brooks", phone: "312-555-0144" } }],
  });
  saveSampleOrder(client, slug, {
    id: "SO-HOLD", company: code, plant_id: "US01-01", customer_id: "NELL", order_date: todayIsoDate(),
    currency: "USD", status: "confirmed", requested_date: pickup,
    lines: [{ line_no: 1, item_id: "FF-R", description: "Rear light", unit: "ea", qty_ordered: "1", unit_price: "18",
      configuration_json: { pickup_hold: { tax_rate: "7.5" } } }],
  });
  const orders = () => {
    window.history.replaceState(null, "", "/try/?studio=sales&sample=" + slug + "#operations/orders");
    render(<QueryClientProvider client={client}><AppStateProvider><SalesCpqView /></AppStateProvider></QueryClientProvider>);
  };
  orders();
  const list = await screen.findByTestId("sales-orders-table");
  expect(list).toHaveTextContent("Pickup date");
  expect(list).not.toHaveTextContent(/Ship|Plant|18\.00/);
  expect(screen.getByText("Due at pickup (1)").parentElement).toHaveTextContent("$19.35");
  expect(screen.getByTestId("so-mobile-card-SO-HOLD")).toHaveTextContent("Pickup " + formatShortDate(pickup, true));
  fireEvent.click(within(list).getByRole("button", { name: "View pickup" }));
  const detail = await screen.findByTestId("sales-order-detail-panel");
  expect(detail).toHaveTextContent("Due at pickup$19.35");
  const edit = () => fireEvent.click(screen.getByRole("button", { name: "Edit pickup" }));
  edit();
  expect(screen.getByRole("button", { name: "Save pickup" })).toBeDisabled();
  fill("Pickup date", todayIsoDate(4));
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  edit();
  expect(screen.getByLabelText("Pickup date")).toHaveValue(pickup);
  fill("Pickup date", todayIsoDate(4));
  fill("Staff note (optional)", "Keep the light wrapped.");
  fireEvent.click(screen.getByRole("button", { name: "Save pickup" }));
  await screen.findByText("Keep the light wrapped.");
  expect(screen.getByTestId("so-mobile-card-SO-HOLD")).toHaveTextContent("Pickup " + formatShortDate(todayIsoDate(4), true));
  click("sales-order-pickup");
  const collection = screen.getByRole("dialog", { name: "Order pickup" });
  expect(collection).toHaveTextContent("Keep the light wrapped.");
  expect(collection).toHaveTextContent(formatShortDate(todayIsoDate(4), true));
  expect(collection).toHaveTextContent("312-555-0144");
  expect(collection).toHaveTextContent("Total $19.35");
  fill("Sales tax (%)", "8");
  fireEvent.click(screen.getByRole("button", { name: "Complete pickup" }));
  expect(await screen.findByRole("dialog", { name: "Paid receipt" })).not.toHaveTextContent(/wrapped|312-555/);
  cleanup();
  orders();
  expect(await screen.findByTestId("so-row-SO-HOLD")).toHaveTextContent("Picked up$19.44");
  click("so-mobile-card-SO-HOLD");
  const collected = await screen.findByTestId("sales-order-detail-panel");
  expect(collected).toHaveTextContent("Receipt total$19.44");
  expect(collected).not.toHaveTextContent("Due at pickup");
  expect(within(collected).queryByRole("button", { name: "Edit pickup" })).toBeNull();
  expect(within(collected).getByRole("button", { name: /View receipt RCPT-/ })).toBeEnabled();
  expect(fetch).not.toHaveBeenCalled();
});

it("carries a shelf count, selling price and plant into an order and keeps the unsold balance distinct from the count", async () => {
  const fetch = vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected network call"));
  const client = new QueryClient();
  loadBrowserRecords(client);
  visit(client, "inventory");
  click("shelf-add-item");
  fill("Item name", "Bicycle tube 27 × 1 1/4");
  fill("Part number", "TUBE");
  fill("Plant", "P100");
  fill("Location", "Blue crate");
  fill("Quantity counted", "12");
  fill("Unit cost (USD)", "4.50");
  fill("Selling price (USD)", "12.95");
  click("save-inventory-count");
  await screen.findByTestId("shelf-row-TUBE");
  click("shelf-receive-stock-btn");
  fill("Plant", "P200");
  fill("Quantity", "9");
  fill("Unit cost (USD)", "4.50");
  fill("Reference", "P200 delivery");
  click("submit-stock-movement-btn");
  const balance = () => screen.getByTestId("shelf-row-TUBE").querySelector('[data-label^="Available"]');
  await waitFor(() => expect(balance()).toHaveTextContent(/^21 ea/));
  fill("Filter stock by plant", "P100");
  fill("Find a part or location", "27x1 1/4");
  click("shelf-sell-TUBE");
  visit(client, "orders");
  expect(await screen.findByTestId("so-line-price-0")).toHaveValue(12.95);
  expect(screen.getByTestId("so-modal-plant-select")).toHaveValue("P100");
  expect(screen.getByTestId("so-line-item-select-0")).toHaveValue("TUBE");
  fill("Line 1 quantity", "7");
  fill("Payment Terms (Days)", "0");
  expect(screen.getByTestId("so-modal-grand-total")).toHaveTextContent("$90.65");
  expect(screen.getByTestId("so-stock-0")).toHaveTextContent("5 left after this order");
  click("so-modal-save-btn");
  await screen.findByTestId("sales-order-detail-panel");
  expect(firstOrder(client)).toMatchObject({ payment_terms_days: 0, lines: [{qty_ordered: "7", unit_price: "12.95"}] });
  expect(checkSampleStock(client, slug, {company: code, part_id: "TUBE", requested_plant: "P100", qty_requested: "6"}))
    .toMatchObject({ promised_qty: "5", shortage_qty: "1" });
  expect(screen.queryByTestId("so-action-ship")).toBeNull();
  const shelf = screen.getByRole("button", {name: "View shelf stock at P100"});
  expect(shelf.closest('td')).toHaveTextContent("12 available for this order");
  fireEvent.click(shelf);
  visit(client, "inventory");
  expect(screen.getByTestId("shelf-search-input")).toHaveValue("TUBE");
  expect(screen.getByTestId("shelf-plant-filter")).toHaveValue("P100");
  const row = await screen.findByTestId("shelf-row-TUBE");
  expect(row).toHaveTextContent("12 ea on hand");
  expect(row).toHaveTextContent("7 for ");
  expect(balance()).toHaveTextContent(/^5 ea/);
  click("shelf-count-TUBE");
  fill("Quantity counted (ea)", "16");
  click("save-inventory-count");
  await waitFor(() => expect(balance()).toHaveTextContent(/^9 ea/));
  click("shelf-receive-stock-btn");
  fill("Quantity", "3");
  fill("Unit cost (USD)", "5.00");
  fill("Reference", "DELIVERY-7");
  expect(screen.getByText("16 → 19 ea")).toBeVisible();
  click("submit-stock-movement-btn");
  await waitFor(() => expect(balance()).toHaveTextContent(/^12 ea/));
  expect(client.getQueryData(["ledger-movements", slug, ""])).toMatchObject({
    movements: expect.arrayContaining([expect.objectContaining({sap_code: "101", reference: "DELIVERY-7", total_value: "15.00"})]),
  });
  click("shelf-count-TUBE");
  fill("Quantity counted (ea)", "7");
  click("save-inventory-count");
  const pickup = await screen.findByTestId("shelf-orders-TUBE");
  expect(balance()).toHaveTextContent(/^0 ea/);
  expect(row).toHaveTextContent("Committed");
  expect(row).toHaveTextContent("7 for ");
  fill("Find a part or location", firstOrder(client).id);
  expect(pickup).toBeVisible();
  fireEvent.click(pickup);
  visit(client, "orders");
  expect(await screen.findByTestId("sales-order-detail-panel")).toHaveTextContent(firstOrder(client).id);
  expect(fetch).not.toHaveBeenCalled();
});

it("names the actual customer on a trial quote without copying a private inquiry", async () => {
  const fetch = vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected network call"));
  const client = new QueryClient();
  loadBrowserRecords(client);
  visit(client, "quotes");
  const press = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
  click("quote-from-inquiry");
  fireEvent.change(screen.getByTestId("quote-paste"), {
    target: { value: "Ray, can you price four outlets? Thanks, June Moreno (817 Orchard St, Cedarville)." },
  });
  press("Review items");
  expect(screen.getByTestId("std-quote-customer-select")).toHaveValue("");
  fill("Description 1", "Garage installation");
  fireEvent.change(screen.getByTestId("quote-price-0"), {target: {value: "760"}});
  press("+ New customer");
  expect(screen.getByLabelText("Customer name")).toHaveValue("June Moreno");
  fill("Email", "june@example.com");
  fill("Payment terms (days)", "0");
  press("Save customer");
  await waitFor(() => expect(screen.getByTestId("std-quote-customer-select")).toHaveDisplayValue("June Moreno"));
  press("+ New catalog item");
  fill("Part number", "INSTALL");
  fill("Item type", "service");
  fill("Internal cost per ea", "445");
  press("Save item");
  await waitFor(() => expect(screen.getByTestId("quote-item-0")).toHaveValue("INSTALL"));
  click("save-standard-quote-btn");
  const review = await screen.findByTestId(/^quote-review-QT-/);
  expect(review).toHaveTextContent("June Moreno");
  expect(review).toHaveTextContent("$760.00");
  const customer = client.getQueryData<{items: {data: {name: string; id: string}}[]}>(["master-customers-cpq", slug])!
    .items.find(c => c.data.name === "June Moreno")!.data;
  expect(customer).toMatchObject({email: "june@example.com", payment_terms_days: 0});
  const draft = client.getQueryData<{quotes: unknown[]}>(["sales-quotes", slug, code])!.quotes[0];
  expect(draft).toMatchObject({customer_id: customer.id, payment_terms_days:0, lines: [{item_id: "INSTALL"}]});
  expect(JSON.stringify({customer, draft})).not.toMatch(/Orchard|Cedarville|four outlets/);
  expect(screen.queryByTestId("quote-stock-INSTALL")).toBeNull();
  press("Record as sent");
  press("I sent this quote");
  fireEvent.click(await screen.findByRole("button", {name: "Record acceptance"}));
  press("Customer accepted");
  await screen.findByText("Ready for an order");
  client.setQueryData<{items: {data: {id:string; payment_terms_days:number}}[]}>(["master-customers-cpq",slug], data => ({
    items:data!.items.map(row => row.data.id !== customer.id ? row : {...row,data:{...row.data,payment_terms_days:60}}),
  }));
  press("Create order");
  expect(screen.getByText("Due on receipt")).toBeVisible();
  fill("Fulfillment plant", "P100");
  press("Create sales order");
  const order = firstOrder(client);
  expect(order).toMatchObject({customer_id: customer.id, payment_terms_days: 0, lines: [{item_id: "INSTALL"}]});
  visit(client, "orders");
  expect(await screen.findByTestId("sales-order-detail-panel")).toHaveTextContent("June Moreno");
  expect(screen.queryByRole("button", {name: /^View shelf stock/})).toBeNull();
  press("Record delivery");
  press("Confirm delivery");
  expect(firstOrder(client).status).toBe("shipped");
  expect(client.getQueryData(["ledger-movements", slug, ""])).toBeUndefined();
  click("so-quote-again");
  visit(client, "quotes");
  expect(await screen.findByTestId("std-quote-customer-select")).toHaveDisplayValue("June Moreno");
  expect(screen.queryByText(/Stock at the original plant/)).toBeNull();
  expect(fetch).not.toHaveBeenCalled();
});

it("matches custom lines independently and issues only the received kit when installation is complete", async () => {
  const fetch = vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected network call"));
  const client = new QueryClient();
  loadBrowserRecords(client);
  visit(client, "quotes");
  const press = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
  click("new-quote-btn");
  const set = (id: string, value: string) => fireEvent.change(screen.getByTestId(id), {target: { value }});
  set("std-quote-customer-select", "C-NORTHSTAR");
  fill("Description 1", "Lighting kit");
  set("quote-price-0", "625");
  fill("Private cost per ea for line 1", "220");
  press("Add item");
  fill("Description 2", "Installation");
  fill("Unit for line 2", "hr");
  set("quote-qty-1", "8");
  set("quote-price-1", "95");
  fill("Private cost per hr for line 2", "-4");
  expect(screen.getByTestId("save-standard-quote-btn")).toBeDisabled();
  fill("Private cost per hr for line 2", "42");
  click("save-standard-quote-btn");
  const customerQuote = await screen.findByTestId(/^quote-review-QT-/);
  expect(customerQuote).toHaveTextContent("$1,385.00");
  expect(customerQuote.querySelector(".sq-paper")).not.toHaveTextContent(/\$(?:220|42|556|829)\.00/);
  press("Record as sent");
  press("I sent this quote");
  fireEvent.click(await screen.findByRole("button", {name: "Record acceptance"}));
  press("Customer accepted");
  await screen.findByText("Ready for an order");
  press("Create order");
  fill("Fulfillment plant", "P100");
  const catalog = async (index: number, sku: string, kind: string, unit: string, cost: string) => {
    fireEvent.click(screen.getAllByRole("button", {name: "+ New catalog item"})[index]);
    fill("Part number", sku);
    fill("Item type", kind);
    expect(Number((screen.getByLabelText("Internal cost per " + unit) as HTMLInputElement).value)).toBe(index ? 42 : 220);
    fill("Internal cost per " + unit, cost);
    press("Save item");
    await screen.findByTestId("award-quote-drawer");
  };
  await catalog(0, "LIGHT", "purchased", "ea", "245");
  expect(screen.getByRole("button", {name: "Create sales order"})).toBeDisabled();
  expect(within(screen.getByLabelText("Catalog item for Installation")).queryByText(/LIGHT/)).toBeNull();
  await catalog(1, "INSTALL", "service", "hr", "45");
  press("Create sales order");
  const order = firstOrder(client);
  expect(order.lines).toMatchObject([{item_id: "LIGHT", qty_ordered: "1"}, {item_id: "INSTALL", qty_ordered: "8"}]);
  visit(client, "orders");
  const panel = await screen.findByTestId("sales-order-detail-panel");
  expect(panel).toHaveTextContent("LIGHT · 1 ea short");
  expect(panel).not.toHaveTextContent("8 hr short");
  expect(panel).toHaveTextContent("$829.00");
  fireEvent.click(within(panel).getByRole("button", {name: "View shelf stock at P100"}));
  visit(client, "inventory");
  expect(await screen.findByTestId("shelf-row-LIGHT")).toBeVisible();
  click("shelf-receive-stock-btn");
  fill("Plant", "P100");
  fill("Quantity", "1");
  fill("Unit cost (USD)", "245");
  fill("Reference", "Shop purchase");
  click("submit-stock-movement-btn");
  await waitFor(() => expect(screen.queryByTestId("submit-stock-movement-btn")).toBeNull());
  visit(client, "orders");
  const row = await screen.findByTestId("so-row-" + order.id);
  fireEvent.click(within(row).getByText(order.id));
  press("Record delivery");
  press("Confirm delivery");
  expect(firstOrder(client).status).toBe("shipped");
  expect(client.getQueryData(["ledger-movements", slug, ""])).toMatchObject({
    movements: [{part_id:"LIGHT", sap_code:"601"}, {part_id:"LIGHT", sap_code:"101"}],
  });
  expect((await screen.findAllByText(/\$780\.00/)).length).toBeGreaterThan(0);
  expect(screen.getByText("-$49.00")).toBeVisible();
  expect(fetch).not.toHaveBeenCalled();
});

it("checks a new quote behind existing demand, records acceptance, converts once and keeps the quoted PO and amounts", async () => {
  const fetch = vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected network call"));
  const client = new QueryClient();
  loadBrowserRecords(client);
  visit(client, "quotes");
  const quote = "QT-MH-2026-01";
  click("quote-row-" + quote);
  fill("Ship from", "P100");
  click("quote-stock-MHC-VALVE-ASSY");
  const verdict = await screen.findByTestId("atp-verdict-banner");
  expect(verdict).toHaveTextContent("0 of 15 covered");
  expect(verdict).toHaveTextContent("30 needed for earlier orders");
  const requested = dayAfter(todayIsoDate(), 44);
  fill("Requested Ship Date", requested);
  click("atp-evaluate-btn");
  await screen.findByTestId("atp-verdict-banner");
  fireEvent.click(within(screen.getByRole("dialog")).getAllByRole("button", { name: "Close" })[0]);
  click("quote-accept-" + quote);
  fill("Customer reference or PO", "PO-811");
  fireEvent.click(screen.getByRole("button", {name:"Customer accepted"}));
  await screen.findByText("Ready for an order");
  click("quote-award-" + quote);
  expect(screen.getByLabelText("Fulfillment plant")).toHaveValue("P100");
  expect(screen.getByLabelText("Customer PO Number")).toHaveValue("PO-811");
  expect(screen.getByLabelText("Customer PO Number")).toHaveAttribute("readonly");
  expect(screen.getByLabelText("Requested ship date")).toHaveValue(requested);
  fireEvent.click(screen.getByRole("button", {name:"Create sales order"}));
  const order = firstOrder(client);
  expect(order).toMatchObject({
    customer_po: "PO-811", plant_id: "P100", requested_date: requested, order_date: todayIsoDate(),
    lines: [{qty_ordered: "15", unit_price: "560.00", requested_date: requested},
      {qty_ordered: "10", unit_price: "78.00", requested_date: requested}],
  });
  expect(checkSampleStock(client, slug, {company: code, part_id: "MHC-VALVE-ASSY", requested_plant: "P100",
    qty_requested: "15", sales_order_id: order.id, sales_order_line: 1}).plant_stocks)
    .toContainEqual(expect.objectContaining({plant: "P100", earlier_demand: "30", available: "0"}));
  visit(client, "orders");
  expect(await screen.findByTestId("sales-order-detail-panel")).toHaveTextContent(order.id);
  click("so-quote-again");
  visit(client, "quotes");
  const repeat = await screen.findByTestId("standard-quote-builder");
  expect(repeat).toHaveTextContent("From " + order.id);
  expect(screen.getByLabelText("Requested ship date")).toHaveValue("");
  fireEvent.change(screen.getByTestId("quote-qty-0"), {target: {value: "30"}});
  expect(repeat).toHaveTextContent("−$72.40 each");
  expect(repeat).toHaveTextContent("45 committed");
  expect(screen.getByTestId("quote-price-0")).toHaveValue("487.60");
  expect(screen.getByTestId("quote-qty-1")).toHaveValue("10");
  click("save-standard-quote-btn");
  expect(await screen.findByRole("button", {name: "From " + order.id})).toBeVisible();
  expect(screen.getAllByText("$15,408.00").length).toBeGreaterThan(0);
  expect(firstOrder(client)).toEqual(order);
  visit(client, "quotes");
  click("quote-row-" + quote);
  expect(screen.queryByTestId("quote-award-" + quote)).toBeNull();
  expect(screen.getByRole("button", {name:"Open " + order.id})).toBeVisible();
  expect(fetch).not.toHaveBeenCalled();
});
