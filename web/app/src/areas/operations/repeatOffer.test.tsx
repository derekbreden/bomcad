import { cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { jsonResp, renderLive } from "../../test/liveView";
import type { SalesOrderRecord } from "../../types/domain";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";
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
