import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { jsonResp, renderLive } from "../../test/liveView";
import type { SalesOrderRecord } from "../../types/domain";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";
import { sampleMargin } from "./sampleMargin";
import type { Margin } from "./marginFacts";
import { priceAtMargin, previousResult, recordedCost } from "./repeatPricing";
import { SalesQuoteEditor } from "./SalesQuoteEditor";
import { repeatEntries, repeatProblem, repeatStock } from "./repeatOffer";

const valve = {
  id: "VALVE", sku: "VA-10", name: "Valve", base_unit: "ea", default_sell_price: "98", standard_unit_cost_6dp: "31",
};
const customer = { id: "C1", name: "Northstar" };
const order: SalesOrderRecord = {
  id: "SO-218", company: "US01", customer_id: customer.id, customer_po: "NB-110", plant_id: "MAIN",
  order_date: "2025-12-01", requested_date: "2025-12-08", currency: "USD",
  notes: [{id: "NOTE-1", body: "Call purchasing first", author: "Shari", created_at: "2025-12-02", resolved: false, kind: "note"}],
  lines: [{
    line_no: 30, item_id: valve.id, description: valve.name, qty_ordered: "12", qty_shipped: "8",
    unit_price: "75.00", unit: valve.base_unit, requested_date: "2025-12-08",
    configuration_json: { estimated_unit_cost: "27.5", quote_id: "OLD", requested_ship_date: "2025-12-08" },
  }],
};
const shelf = {plant_id: "MAIN", available: "10", open_demand_qty: "3", safety_stock: "2"};
const stock = [{part_id: valve.id, by_plant: [shelf]}] as MultiPlantPartDto[];

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

it("checks today's quantity price and stock, preserving the prior order and keeping its notes private", async () => {
  const saved: unknown[] = [];
  const original = structuredClone(order);
  const onSaved = vi.fn();
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const body = JSON.parse(String(init?.body ?? "{}"));
    const ok = (data: unknown) => jsonResp({ok: true, data});
    if (path.endsWith("/ops/multi-plant-stock")) return ok({parts: stock});
    if (path.endsWith("/sales/price-lookup")) return ok({
      net_unit_price: body.qty >= 15 ? "82.50" : "86", unit_cost: "29.50", list_price: "86", price_list_id: "OEM",
    });
    if (path.endsWith("/sales/quotes") && init?.method === "POST") {
      saved.push(body);
      return ok({quote: {...body, id: "QT-NEW", status: "draft"}});
    }
    return ok({items: []});
  });
  renderLive("midwest", "enterprise_mfg", <SalesQuoteEditor tenant="midwest" company={order.company}
    source="blank" live repeat={order} canAddItems={false} customers={[customer]} items={[valve]}
    onSaved={onSaved} onCancel={vi.fn()} onConfigure={vi.fn()}/>);
  expect(await screen.findByTestId("quote-qty-0")).toHaveValue("12");
  expect(screen.getByLabelText("Requested ship date")).toHaveValue("");
  expect(screen.getByLabelText("Notes for the customer")).toHaveValue("");
  expect(screen.getByTestId("std-quote-customer-select")).toBeDisabled();
  fireEvent.click(screen.getByText(/1 order note/));
  expect(screen.getByText(/Call purchasing first/)).toBeVisible();
  await waitFor(() => expect(screen.getByTestId("quote-price-0")).toHaveValue("86.00"));
  fireEvent.change(screen.getByTestId("quote-qty-0"), {target: {value: "15"}});
  expect(await screen.findByText("+$7.50 each")).toBeVisible();
  expect(screen.getByText("$27.50 → $29.50")).toBeVisible();
  expect(screen.getByText("10 short")).toBeVisible();
  fireEvent.click(screen.getByRole("button", {name: "Use last price"}));
  expect(await screen.findByText("Same price")).toBeVisible();
  fireEvent.click(screen.getByRole("button", {name: "Use $82.50 per unit"}));
  await waitFor(() => expect(screen.getByTestId("save-standard-quote-btn")).toBeEnabled());
  fireEvent.click(screen.getByTestId("save-standard-quote-btn"));
  await waitFor(() => expect(onSaved).toHaveBeenCalledWith("QT-NEW"));
  expect(saved).toMatchObject([{customer_id: customer.id, lines: [{
    qty: "15", unit_price: "82.50", item_id: valve.id, configuration_json: {repeat_order_id: order.id, repeat_line_no: 30},
  }]}]);
  expect(JSON.stringify(saved)).not.toMatch(/Call purchasing|2025-12|OLD|NB-110|27\.5|requested_ship_date/);
  expect(order).toEqual(original);
});

it("counts a shared shelf only once and catches retired or mismatched order lines", () => {
  const entries = repeatEntries(order);
  entries.push({...entries[0], previousLine: undefined, quantity: "2"});
  expect(repeatStock(order, entries, entries[0], stock)).toMatchObject({required: 14, free: 5, short: 9});
  expect(repeatStock(order, entries, entries[0], [])).toBeUndefined();
  expect(repeatProblem(order, entries, [])).toContain("Choose a current catalog item");
  expect(repeatProblem(order, entries, [{...valve, base_unit: "kg"}])).toContain("Check the unit");
  expect(repeatProblem({...order, lines: [{...order.lines[0], is_configured_mto: true}]}, entries, [valve]))
    .toContain("Review this configuration");
});

const fulfilled: SalesOrderRecord = { ...order, status: "shipped", lines: [{ ...order.lines[0], qty_ordered: "4", qty_shipped: "4", unit_price: "70" }] };
const result: Margin = {
  version: 3, customer_name: "Northstar", can_edit: true, can_invoice: false, materials_only: false,
  order_value: "280", estimated_cost: "110", estimated_margin: "170", delivered_value: "280",
  delivered_estimate: "170", invoiced: "280", credits: "0", goods_cost: "127", return_cost_change: "0",
  additional_cost: "8", contribution: "145", available: [], gaps: [],
  lines: [{ line_no: 30, estimated_unit_cost: "27.5", delivered_cost: "127", unbilled: "0", uncosted: "0" }],
  entries: [
    { kind: "receipt", date: "2025-12-06", reference: "CHECK201", amount: "280", detail: "INV1" },
    { kind: "freight", date: "2025-12-07", reference: "UPS 310", amount: "8", detail: "Recorded on order" },
  ],
};

it("prices twice as many from the actual delivery, keeping freight flat and payment records private", async () => {
  const original = structuredClone(fulfilled);
  const saved: unknown[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const body = JSON.parse(String(init?.body ?? "{}"));
    const ok = (data: unknown) => jsonResp({ok: true, data});
    if (path.endsWith("/ops/multi-plant-stock")) return ok({parts: stock});
    if (path.endsWith("/sales/price-lookup")) return ok({net_unit_price: "75", unit_cost: "29.50"});
    if (path.endsWith("/orders/SO-218/margin")) return ok(result);
    if (path.endsWith("/sales/quotes") && init?.method === "POST") {
      saved.push(body);
      return ok({quote: {...body, id: "QT-NEW", status: "draft"}});
    }
    return ok({items: []});
  });
  renderLive("midwest", "enterprise_mfg", <SalesQuoteEditor tenant="midwest" company={fulfilled.company}
    source="blank" live repeat={fulfilled} canAddItems={false} customers={[customer]} items={[valve]}
    onSaved={vi.fn()} onCancel={vi.fn()} onConfigure={vi.fn()}/>);
  const summary = within(await screen.findByRole("region", {name: "Previous order"}));
  expect(await summary.findByText("$145.00")).toBeVisible();
  fireEvent.click(summary.getByText(/\$25\.00 below estimate/));
  expect(summary.getByText("−$17.00")).toBeVisible();
  expect(summary.getByText("−$8.00")).toBeVisible();
  fireEvent.change(screen.getByTestId("quote-qty-0"), {target: {value: "8"}});
  expect(await screen.findByText("$27.50 → $29.50")).toBeVisible();
  fireEvent.click(screen.getByRole("button", {name: "Use recorded cost"}));
  fireEvent.click(screen.getByRole("button", {name: /Allow \$8.00 once/}));
  expect(screen.getByRole("button", {name: "Use current cost · $29.50"})).toBeVisible();
  expect(screen.getByText("$262.00")).toBeVisible();
  fireEvent.change(screen.getByLabelText("Target margin (%)"), {target: {value: "60"}});
  expect(screen.getByText("$655.04")).toBeVisible();
  fireEvent.click(screen.getByRole("button", {name: "Use $81.88 each"}));
  await waitFor(() => expect(screen.getByTestId("save-standard-quote-btn")).toBeEnabled());
  fireEvent.click(screen.getByTestId("save-standard-quote-btn"));
  await waitFor(() => expect(saved).toHaveLength(1));
  expect(saved[0]).toMatchObject({lines: [{qty: "8", unit_price: "81.88", line_total: "655.04",
    configuration_json: {repeat_order_id: fulfilled.id, repeat_line_no: 30, repeat_cost: {amount: "127", quantity: "4"}, additional_batch_cost: "8.00"}}]});
  expect(JSON.stringify(saved)).not.toMatch(/CHECK201|UPS 310|Call purchasing|OLD|2025-12/);
  expect(fulfilled).toEqual(original);
});

it("keeps recorded unit rates limited to comparable, complete deliveries and separates credits from returns", () => {
  const first = repeatEntries(fulfilled)[0];
  const unbilled = previousResult(fulfilled, {...result, invoiced: "0", contribution: undefined, lines: [{...result.lines[0], unbilled:"4"}]}, false);
  expect(unbilled).toMatchObject({status: "Not fully invoiced", cost: 135, result: undefined});
  expect(recordedCost(fulfilled, first, "purchased", unbilled)).toBeUndefined();
  const credited = previousResult(fulfilled, {...result, credits: "15", contribution:"130"}, false);
  expect(credited.sales).toBe(265);
  expect(credited.changes).toContainEqual({name:"Customer credits",amount:-15});
  expect(recordedCost(fulfilled, first, "purchased", credited)).toEqual({quantity:"4", amount:"127"});
  expect(recordedCost(fulfilled, first, "service", credited)).toBeUndefined();
  expect(recordedCost(fulfilled, {...first, part:"OTHER"}, "purchased", credited)).toBeUndefined();
  for (const prior of [
    previousResult(order, result, false),
    previousResult(fulfilled, {...result, contribution:undefined, lines:[{...result.lines[0], uncosted:"2"}]}, false),
    previousResult(fulfilled, {...result, return_cost_change:"-31.75"}, false),
    previousResult(fulfilled, {...result, gaps:["Check invoice INV1"]}, false),
    previousResult(fulfilled, result, true),
  ]) expect(recordedCost(fulfilled, first, "purchased", prior)).toBeUndefined();
});

it("keeps a quoted allowance out of delivered sample unit cost and counts a subsequent receipt once", () => {
  const prior = {...fulfilled, lines: [{...fulfilled.lines[0],
    configuration_json: { estimated_unit_cost: "33.75", additional_batch_cost: "8" }}]};
  const shipments = [{ id: "SHIP", date: "2025-12-02", lines: [{line_no: 30, qty:"4"}] }];
  const before = previousResult(prior, sampleMargin(prior, shipments, []), true);
  expect(before).toMatchObject({missingAllowance:true, allowance:8, direct:127, extra:0, estimated:145});
  const after = previousResult(prior, sampleMargin(prior, shipments, result.entries.slice(1)), true);
  expect(after).toMatchObject({missingAllowance:false, allowance:8, direct:127, extra:8, result:145, changes:[]});
});

it("sets a margin floor across a mixed quote, respects fractional hours and never silently lowers other lines", () => {
  expect(priceAtMargin(605, 8, 625, "60")).toMatchObject({price:"110.94",sales:1512.52,profit:907.52});
  expect(priceAtMargin(225, 1.5, 100, "55")).toMatchObject({price:"266.67",sales:500});
  expect(priceAtMargin(200, 3, 0, "100")).toBeUndefined();
  expect(priceAtMargin(0, 3, 0, "10")).toBeUndefined();
  expect(priceAtMargin(200, 0, 0, "10")).toBeUndefined();
  expect(priceAtMargin(200, 1, 650, "10")).toBeUndefined();
});
