import { afterEach, expect, it, vi } from "vitest";
import { fireEvent, screen } from "@testing-library/react";
import { jsonResp, renderLive } from "../../test/liveView";
import type { CapabilityMap, SalesOrderRecord } from "../../types/domain";
import { ProductionBuild } from "./ProductionBuild";

afterEach(() => {
  localStorage.clear();
  vi.restoreAllMocks();
});

function setup(caps: Partial<CapabilityMap>, { status = "released", short = false, changed = false, incoming = false, alternatives = false } = {}) {
  const tenant = "workshop";
  const company = "US01";
  const plant_id = "P1";
  const sku = "METER-D-Q1";
  const component = { part_id: "PCB", unit: "ea", qty_required: "4" };
  const study = { tenant, company, plant: plant_id, partId: "METER", partName: "Meter",
    toRevision: "D", quantity: 2, components: [component] };
  const order: SalesOrderRecord = {
    company, plant_id, id: "SO-1", customer_id: "C1", order_date: "2026-12-01", currency: "USD", status: "confirmed",
    lines: [{ line_no: 1, item_id: sku, description: "Meter with two boards", qty_ordered: "2", unit: "ea", unit_price: "90",
      is_configured_mto: true, configured_sku: sku, configuration_json: { study } }],
  };
  const job = { company, plant_id, id: "WO-1", item_id: sku, sales_order_id: order.id, qty_ordered: "2",
    revision: "D", status, components: [{ ...component, qty_required: changed ? "3" : "4" }] };
  const writes: unknown[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const ok = (data: unknown) => jsonResp({ ok: true, data });
    if (init?.method === "POST") {
      writes.push({ path, body: JSON.parse(String(init.body)) });
      return jsonResp({ ok: false, error: { code: "MISSING_PARTS", message: "Another order took these boards." } }, 422);
    }
    if (path.endsWith("/ops/work-orders")) return ok({ work_orders: [job] });
    if (path.endsWith("/master/items")) return ok({ items: [{ id: "PCB", data: {
      id: "PCB", company, name: "Control board", standard_unit_cost_6dp: "14.25", base_unit: "ea",
    } }] });
    if (path.endsWith("/master/boms")) return ok({ items: alternatives ? ["A", "B"].map(revision => ({
      data: { id: "BOARD-" + revision, parent_item_id: "PCB", revision, plant_id, company },
    })) : [] });
    if (path.endsWith("/availability")) return ok({ all_available: !short, components: [{
      ...component, description: "Control board", qty_remaining: "4", available: short ? "3" : "4",
      shortfall: short ? "1" : "0", ...(incoming ? { next_po_id: "PO-3", incoming_qty: "20" } : {}),
    }] });
    if (path.endsWith("/ledger/stock")) return ok({ positions: [{ plant: plant_id, storage_location: "Rack A" }] });
    return ok({});
  });
  renderLive(tenant, "hardware_d2c", <ProductionBuild order={order} />, { capabilities: caps });
  return writes;
}

it("keeps the production record visible without offering stock actions to a sales-only user", async () => {
  const writes = setup({ can_write_sales: true, can_post_stock: false });
  expect(await screen.findByText("Stock posting needed.")).toBeVisible();
  expect(screen.getByRole("button", { name: "WO-1" })).toBeVisible();
  expect(screen.queryByText("Complete 2 units")).toBeNull();
  expect(writes).toHaveLength(0);
});

it("keeps production release with an authorized person", async () => {
  setup({ can_edit_planning_params: true, can_post_stock: true }, { status: "planned" });
  expect(await screen.findByText("Production release needed.")).toBeVisible();
  expect(screen.queryByText("Release work order")).toBeNull();
});

it("points an incoming component at its purchase order without making a second receipt", async () => {
  setup({ can_post_stock: true }, { short: true, incoming: true });
  expect(await screen.findByRole("button", { name: "PO-3" })).toBeVisible();
  expect(screen.queryByText("Receive Control board")).toBeNull();
});

it("requires a choice among valid subassembly revisions and plans only the missing amount", async () => {
  const writes = setup({ can_edit_planning_params: true }, { short: true, alternatives: true });
  const plan = await screen.findByRole("button", { name: "Plan 1 × PCB" });
  expect(plan).toBeDisabled();
  fireEvent.change(screen.getByRole("combobox", { name: "Bill of materials" }), { target: { value: "BOARD-B" } });
  fireEvent.click(plan);
  await screen.findByRole("alert");
  expect(writes).toEqual([{ path: expect.stringMatching(/\/ops\/work-orders$/), body: expect.objectContaining({
    company: "US01", plant_id: "P1", item_id: "PCB", qty_ordered: "1", revision: "B",
    bom_id: "BOARD-B", sales_order_id: "SO-1", auto_release: false,
  }) }]);
});

it("stops if the work order was edited away from its reviewed components", async () => {
  setup({ can_post_stock: true }, { changed: true });
  expect(await screen.findByRole("alert")).toHaveTextContent("reviewed revision");
  expect(screen.queryByText("Complete 2 units")).toBeNull();
});

it("rechecks a failed issue from the server and keeps the order open", async () => {
  const writes = setup({ can_post_stock: true });
  fireEvent.click(await screen.findByRole("button", {name: "Complete 2 units"}));
  expect(await screen.findByRole("alert")).toHaveTextContent("Another order took these boards.");
  expect(writes).toEqual([{path: expect.stringMatching(/\/ops\/work-orders\/WO-1\/complete$/), body: expect.objectContaining({
    company: "US01", storage_location: "Rack A", good_qty: "2", lot_id: "WO-1",
    backflush_remaining: true, close_when_complete: true,
  })}]);
  expect(screen.queryByText("2 units built")).toBeNull();
});
