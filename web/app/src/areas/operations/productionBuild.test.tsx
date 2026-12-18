import { afterEach, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { jsonResp, renderLive } from "../../test/liveView";
import type { CapabilityMap, SalesOrderRecord } from "../../types/domain";
import { ProductionBuild } from "./ProductionBuild";

afterEach(() => {
  localStorage.clear();
  vi.restoreAllMocks();
});

const tenant = "workshop";
const company = "US01";
const plant_id = "P1";

function setup(caps: Partial<CapabilityMap>, { status = "released", short = false, changed = false, incoming = false, alternatives = false } = {}) {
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
    if (path.endsWith("/master/vendors")) return ok({ items: [] });
    if (path.endsWith("/master/purchase-orders")) return ok({ items: [{ id: "PO-3", archived: false, data: {
      id: "PO-3", company, plant_id, vendor_id: "V-PCBA", order_date: "2026-12-01", currency: "USD",
      lines: [{ line_no: 10, item_id: "PCB", description: "Control board", unit_cost: "14", unit: "ea",
        qty_ordered: "20", qty_received: "0" }],
    } }] });
    if (path.endsWith("/availability")) return ok({ all_available: !short, components: [{
      ...component, description: "Control board", qty_remaining: "4", available: short ? "3" : "4",
      shortfall: short ? "1" : "0", ...(incoming ? { next_po_id: "PO-3", incoming_qty: "20" } : {}),
    }] });
    if (path.endsWith("/ledger/stock")) return ok({ positions: [{ plant: plant_id, part_id: "PCB", storage_location: "Rack A" }] });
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

it("receives an incoming component against its purchase order", async () => {
  const writes = setup({ can_post_stock: true }, { short: true, incoming: true });
  expect(await screen.findByRole("button", { name: "PO-3" })).toBeVisible();
  expect(screen.queryByRole("button", { name: /^Buy/ })).toBeNull();
  fireEvent.click(await screen.findByRole("button", { name: "Receive 20" }));
  await screen.findByRole("alert");
  expect(writes).toEqual([{ path: expect.stringMatching(/\/procure\/purchase-orders\/PO-3\/receive$/), body: expect.objectContaining({
    company: "US01", storage_location: "Rack A", lines: [{ po_line_no: 10, quantity_received: "20" }],
  }) }]);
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

const owner: Partial<CapabilityMap> = {
  can_post_stock: true, can_release_production: true, can_edit_engineering_master: true, can_approve_po: true,
};

function plainOrder({ known = false, vendors = [] as unknown[], blank = {} as Record<string, unknown>, shelved = true,
  history = true, refused = 0 } = {}) {
  const order: SalesOrderRecord = {
    company, plant_id, id: "SO-2", customer_id: "C2", order_date: "2026-12-15", currency: "USD", status: "confirmed",
    lines: [{ line_no: 10, item_id: "PA-100", description: "Pump adapter", qty_ordered: "12", unit: "ea", unit_price: "38.50" }],
  };
  const job = { company, plant_id, id: "WO-7", item_id: "PA-100", sales_order_id: order.id, qty_ordered: "12",
    revision: "A", status: "released", start_date: "2026-12-17", due_date: "2026-12-30", components: known ? [
      { part_id: "BLANK-6061", unit: "ea", qty_required: "12" },
    ] : [] };
  const writes: { method: string; path: string; body: unknown }[] = [];
  const suppliers = [...vendors];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const ok = (data: unknown) => jsonResp({ ok: true, data });
    if (init?.method === "POST" || init?.method === "PUT") {
      const body = JSON.parse(String(init.body));
      writes.push({ method: init.method, path, body });
      if (path.endsWith("/master/vendors")) suppliers.push({ id: body.id, archived: false, data: body });
      if (path.endsWith("/procure/purchase-orders") && refused-- > 0) {
        return jsonResp({ ok: false, error: { code: "VALIDATION", message: "Choose a unit the part is bought in." } }, 422);
      }
      return ok(path.endsWith("/procure/purchase-orders") ? { record: { id: "PO-2026-0001", ...body } } : {});
    }
    if (path.endsWith("/ops/work-orders")) return ok({ work_orders: [job] });
    if (path.endsWith("/master/items")) return ok({ items: [
      { id: "PA-100", data: { id: "PA-100", company, name: "Pump adapter", kind: "manufactured", base_unit: "ea",
        standard_unit_cost_6dp: "0", default_sell_price: "38.50" } },
      ...known ? [{ id: "BLANK-6061", data: { id: "BLANK-6061", company, name: "6061 blank", kind: "purchased",
        base_unit: "ea", standard_unit_cost_6dp: "9.25", default_sell_price: "0", ...blank } }] : [],
    ] });
    if (path.endsWith("/master/boms")) return ok({ items: [] });
    if (path.endsWith("/master/vendors")) return ok({ items: suppliers });
    if (path.endsWith("/availability")) return ok({ all_available: !known, components: known ? [{
      part_id: "BLANK-6061", description: "6061 blank", unit: "ea", qty_required: "12", qty_remaining: "12",
      available: "8", shortfall: "4", incoming_qty: "0",
    }] : [] });
    if (path.endsWith("/ledger/stock")) return ok({ positions: known && shelved ? [{ plant: plant_id, part_id: "BLANK-6061", storage_location: "MAIN" }] : [] });
    if (path.endsWith("/ledger/movements")) return ok({ movements: history ? [{ id: "M1", part_id: "BLANK-6061" }] : [] });
    return ok({});
  });
  renderLive(tenant, "cnc_job_shop", <ProductionBuild order={order} />, { capabilities: owner });
  return writes;
}

it("asks once what a plain order's item is made from and keeps it for the next build", async () => {
  const writes = plainOrder();
  expect(await screen.findByText("What is one Pump adapter made from?")).toBeVisible();
  expect(screen.getByText(/starts Dec 17/)).toBeVisible();
  expect(screen.queryByRole("button", { name: /^Complete/ })).toBeNull();
  fireEvent.change(screen.getByLabelText("Material"), { target: { value: "6061 blank" } });
  fireEvent.change(screen.getByLabelText("Cost each"), { target: { value: "9.25" } });
  fireEvent.change(screen.getByLabelText("On hand"), { target: { value: "8" } });
  fireEvent.click(screen.getByRole("button", { name: "Save materials" }));
  await waitFor(() => expect(writes).toHaveLength(4));
  expect(writes).toEqual([
    { method: "POST", path: expect.stringMatching(/\/master\/items$/), body: expect.objectContaining({
      id: "6061-BLANK", sku: "6061-BLANK", name: "6061 blank", kind: "purchased", standard_unit_cost_6dp: "9.25" }) },
    { method: "POST", path: expect.stringMatching(/\/master\/boms$/), body: expect.objectContaining({
      id: "BOM-PA-100", parent_item_id: "PA-100", plant_id: "P1", revision: "A",
      lines: [expect.objectContaining({ component_item_id: "6061-BLANK", qty_per: "1", unit: "ea" })] }) },
    { method: "PUT", path: expect.stringMatching(/\/ops\/work-orders\/WO-7\/components$/), body: {
      company: "US01", components: [{ part_id: "6061-BLANK", description: "6061 blank", unit: "ea", qty_required: "12" }] } },
    { method: "POST", path: expect.stringMatching(/\/ledger\/movements$/), body: expect.objectContaining({
      movement_type: "561", part_id: "6061-BLANK", qty: "8", unit_cost: "9.25", storage_location: "MAIN" }) },
  ]);
});

const miller = { id: "V-MILLER", archived: false, data: { id: "V-MILLER", company, code: "V-MILLER", name: "Miller Metals", currency: "USD" } };
const usualPrice = { plant_mrp: { P1: { preferred_vendor_id: "V-MILLER", pir_price_breaks: [
  { min_qty: "1", unit_price_6dp: "9.400000", currency: "USD" },
] } } };

it("buys a shortage for the work order from its usual supplier at their price in one click", async () => {
  const writes = plainOrder({ known: true, vendors: [miller], blank: usualPrice });
  expect(await screen.findByText("4 short")).toBeVisible();
  expect(screen.getByText("Miller Metals · $9.40 each · $37.60")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Buy 4" }));
  await waitFor(() => expect(writes).toHaveLength(1));
  expect(writes[0]).toEqual({ method: "POST", path: expect.stringMatching(/\/procure\/purchase-orders$/), body: {
    company: "US01", plant_id: "P1", vendor_id: "V-MILLER", order_date: expect.any(String),
    expected_date: "2026-12-17", required_date: "2026-12-17", currency: "USD", is_subcontract: false, status: "issued",
    lines: [{ line_no: 10, item_id: "BLANK-6061", description: "6061 blank", qty_ordered: "4", unit: "ea", unit_cost: "9.40",
      item_category: "stock", work_order_id: "WO-7", required_date: "2026-12-17" }],
  } });
  expect(screen.queryByTestId("new-po-modal")).toBeNull();
});

it("changes a usual purchase in the purchase order drawer, for the work order it was opened from", async () => {
  const writes = plainOrder({ known: true, vendors: [miller], blank: usualPrice });
  fireEvent.click(await screen.findByRole("button", { name: "Change" }));
  const drawer = within(await screen.findByTestId("new-po-modal"));
  await waitFor(() => expect(drawer.getByLabelText("Supplier")).toHaveValue("Miller Metals"));
  expect(drawer.getByRole("button", { name: "WO-7" })).toBeVisible();
  expect(drawer.getByDisplayValue("9.40")).toBeVisible();
  fireEvent.change(drawer.getByDisplayValue("4"), { target: { value: "10" } });
  fireEvent.click(drawer.getByRole("button", { name: "Issue Purchase Order" }));
  await waitFor(() => expect(screen.queryByTestId("new-po-modal")).toBeNull());
  expect(writes).toEqual([expect.objectContaining({ body: expect.objectContaining({ vendor_id: "V-MILLER", lines: [
    expect.objectContaining({ item_id: "BLANK-6061", qty_ordered: "10", unit_cost: "9.40", work_order_id: "WO-7" }),
  ] }) })]);
});

it("adds a new supplier on the first purchase", async () => {
  const writes = plainOrder({ known: true });
  expect(await screen.findByText("$9.25 each")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Buy 4…" }));
  const drawer = within(await screen.findByTestId("new-po-modal"));
  await waitFor(() => expect(drawer.getByLabelText("Supplier")).toHaveFocus());
  fireEvent.change(drawer.getByLabelText("Supplier"), { target: { value: "Miller Metals" } });
  fireEvent.click(drawer.getByRole("button", { name: "Issue Purchase Order" }));
  await waitFor(() => expect(writes).toHaveLength(2));
  expect(writes[0]).toEqual({ method: "POST", path: expect.stringMatching(/\/master\/vendors$/), body: {
    id: "V-MILLER-METALS", company: "US01", code: "V-MILLER-METALS", name: "Miller Metals", currency: "USD", payment_terms_days: 30,
  } });
  expect(writes[1]).toMatchObject({ body: { vendor_id: "V-MILLER-METALS", lines: [expect.objectContaining({
    qty_ordered: "4", unit_cost: "9.25", work_order_id: "WO-7" })] } });
});

it("adds a new supplier once, even when its first order is refused", async () => {
  const writes = plainOrder({ known: true, refused: 1 });
  fireEvent.click(await screen.findByRole("button", { name: "Buy 4…" }));
  const drawer = within(await screen.findByTestId("new-po-modal"));
  fireEvent.change(drawer.getByLabelText("Supplier"), { target: { value: "Miller Metals" } });
  fireEvent.click(drawer.getByRole("button", { name: "Issue Purchase Order" }));
  expect(await screen.findByText(/Choose a unit the part is bought in/)).toBeVisible();
  await waitFor(() => expect(drawer.getByRole("button", { name: "Issue Purchase Order" })).toBeEnabled());
  fireEvent.click(drawer.getByRole("button", { name: "Issue Purchase Order" }));
  await waitFor(() => expect(screen.queryByTestId("new-po-modal")).toBeNull());
  expect(writes.map(({ path, body }) => [path.split("/").pop(), (body as { vendor_id?: string }).vendor_id])).toEqual([
    ["vendors", undefined], ["purchase-orders", "V-MILLER-METALS"], ["purchase-orders", "V-MILLER-METALS"],
  ]);
});

it("counts a part the company has never stocked before buying the rest", async () => {
  const writes = plainOrder({ known: true, shelved: false, history: false });
  const onHand = await screen.findByLabelText("On hand");
  fireEvent.change(onHand, { target: { value: "8" } });
  fireEvent.click(screen.getByRole("button", { name: "Count" }));
  await waitFor(() => expect(writes).toHaveLength(1));
  expect(writes[0]).toMatchObject({ method: "POST", path: expect.stringMatching(/\/ledger\/movements$/), body: {
    movement_type: "561", part_id: "BLANK-6061", qty: "8", unit_cost: "9.25", storage_location: "MAIN", expected_on_hand: "0" } });
});

it("does not ask to count a part that ran out", async () => {
  plainOrder({ known: true, shelved: false, history: true });
  expect(await screen.findByRole("button", { name: "Buy 4…" })).toBeVisible();
  await waitFor(() => expect(vi.mocked(globalThis.fetch).mock.calls.some(([input]) =>
    String(input).includes("/ledger/movements"))).toBe(true));
  await new Promise(resolve => setTimeout(resolve, 20));
  expect(screen.queryByLabelText("On hand")).toBeNull();
});

it("shows a build for each line the order makes", async () => {
  const order: SalesOrderRecord = {
    company, plant_id, id: "SO-3", customer_id: "C2", order_date: "2026-12-15", currency: "USD", status: "confirmed",
    lines: [
      { line_no: 10, item_id: "PA-100", description: "Pump adapter", qty_ordered: "12", unit: "ea", unit_price: "38.50" },
      { line_no: 20, item_id: "BOLT-KIT", description: "Bolt kit", qty_ordered: "12", unit: "ea", unit_price: "4.00" },
      { line_no: 30, item_id: "FL-200", description: "Flange", qty_ordered: "6", unit: "ea", unit_price: "61.00" },
    ],
  };
  const job = (id: string, item: string, qty: string) => ({ company, plant_id, id, item_id: item, sales_order_id: "SO-3",
    qty_ordered: qty, revision: "A", status: "released", start_date: "2026-12-17", due_date: "2026-12-30",
    components: [{ part_id: "BLANK-" + item, unit: "ea", qty_required: qty }] });
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const ok = (data: unknown) => jsonResp({ ok: true, data });
    if (path.endsWith("/ops/work-orders")) return ok({ work_orders: [job("WO-11", "PA-100", "12"), job("WO-12", "FL-200", "6")] });
    if (path.endsWith("/master/items")) return ok({ items: [] });
    if (path.endsWith("/master/boms") || path.endsWith("/master/vendors")) return ok({ items: [] });
    if (path.endsWith("/availability")) return ok({ all_available: true, components: [] });
    if (path.endsWith("/ledger/stock")) return ok({ positions: [] });
    return ok({});
  });
  renderLive(tenant, "cnc_job_shop", <ProductionBuild order={order} />, { capabilities: owner });
  const builds = await screen.findAllByRole("region", { name: "Build for this order" });
  await waitFor(() => expect(screen.getAllByRole("region", { name: "Build for this order" })).toHaveLength(2));
  expect(builds[0]).toHaveTextContent("Build 12 units");
  expect(screen.getByRole("button", { name: "WO-11" })).toBeVisible();
  expect(screen.getByRole("button", { name: "WO-12" })).toBeVisible();
  expect(screen.getByText("Build 6 units")).toBeVisible();
});
