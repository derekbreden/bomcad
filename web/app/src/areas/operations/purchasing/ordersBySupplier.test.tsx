import { afterEach, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { queueNavHints } from "../../../lib/navHints";
import { jsonResp, renderLive } from "../../../test/liveView";
import { MaterialsBomView } from "../../engineering/MaterialsBomView";
import { InventoryRemnantsView } from "../InventoryRemnantsView";
import { NewPurchaseOrder } from "./NewPurchaseOrder";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

const buyer = { can_create_draft_po: true, can_approve_po: true, can_manage_procurement: true, can_post_stock: true };
const part = (id: string, name: string, supplier?: string) => ({
  id, company: "US01", sku: id, name, kind: "purchased", base_unit: "ea", standard_unit_cost_6dp: "10.000000",
  default_sell_price: "0", plant_mrp: supplier ? { P100: { preferred_vendor_id: supplier } } : {},
});
const parts = [part("ENCL", "Enclosure", "V-ALPHA"), part("BOARD", "Main board", "V-BETA"), part("CLAMP", "Pipe clamp")];
const suppliers = [
  { id: "V-ALPHA", company: "US01", code: "V-ALPHA", name: "Alpha Enclosures", currency: "USD" },
  { id: "V-BETA", company: "US01", code: "V-BETA", name: "Beta Boards", currency: "USD" },
  { id: "V-EURO", company: "US01", code: "V-EURO", name: "Stuttgart Anodize GmbH", currency: "EUR", is_subcontractor: true },
];

/** A workspace that knows the three parts and two suppliers, and records what is written. */
function workspace() {
  const writes: { path: string; body: Record<string, unknown> }[] = [];
  const vendors = [...suppliers];
  const list = (rows: Array<{ id: string; [field: string]: unknown }>) =>
    jsonResp({ ok: true, data: { items: rows.map((data) => ({ id: data.id, version: 1, archived: false, data })), total: rows.length } });
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (init?.method === "POST") {
      const body = JSON.parse(String(init.body));
      writes.push({ path, body });
      if (path.endsWith("/master/vendors")) vendors.push(body);
      return jsonResp({ ok: true, data: path.endsWith("/procure/purchase-orders") ? { record: { ...body, id: `PO-2026-000${writes.length}` } } : {} });
    }
    if (path.endsWith("/master/items")) return list(parts);
    if (path.endsWith("/master/vendors")) return list([...vendors]);
    if (path.endsWith("/master/plants")) return list([{ id: "P100", plant_id: "P100", company: "US01", name: "Main" }]);
    if (path.endsWith("/master/boms")) return list([{ id: "BOM-VALVE", company: "US01", parent_item_id: "VALVE", revision: "A",
      plant_id: "P100", base_qty: "1", lines: parts.map((p) => ({ component_item_id: p.id, qty_per: "1", unit: "ea" })) }]);
    return jsonResp({ ok: true, data: { items: [], parts: [] } });
  });
  return writes;
}

async function place(supplier: string, line: string) {
  const drawer = within(await screen.findByTestId("new-po-modal"));
  await waitFor(() => expect(drawer.getByLabelText("Supplier")).toHaveValue(supplier));
  expect(drawer.getAllByLabelText("Part / Item Code").map((input) => (input as HTMLInputElement).value)).toEqual([line]);
  return drawer;
}

it("orders a BOM's short parts from each part's usual supplier, then the parts with none", async () => {
  const writes = workspace();
  renderLive("valves", "enterprise_mfg", <MaterialsBomView />, { capabilities: buyer });
  const order = await screen.findByRole("button", { name: "Order 3 short parts · 3 suppliers" });
  fireEvent.click(order);
  fireEvent.click((await place("Alpha Enclosures", "ENCL")).getByRole("button", { name: "Issue Purchase Order" }));
  fireEvent.click((await place("Beta Boards", "BOARD")).getByRole("button", { name: "Issue Purchase Order" }));
  const last = await place("", "CLAMP");
  await waitFor(() => expect(last.getByLabelText("Supplier")).toHaveFocus());
  fireEvent.change(last.getByLabelText("Supplier"), { target: { value: "Clamp Supply" } });
  fireEvent.click(last.getByRole("button", { name: "Issue Purchase Order" }));
  await waitFor(() => expect(screen.queryByTestId("new-po-modal")).toBeNull());
  expect(writes.map(({ path, body }) => [path.split("/").pop(), body.vendor_id,
    (body.lines as Array<{ item_id: string }> | undefined)?.map((line) => line.item_id)])).toEqual([
    ["purchase-orders", "V-ALPHA", ["ENCL"]],
    ["purchase-orders", "V-BETA", ["BOARD"]],
    ["vendors", undefined, undefined],
    ["purchase-orders", "V-CLAMP-SUPPLY", ["CLAMP"]],
  ]);
});

it("splits parts handed to Purchasing by usual supplier the same way", async () => {
  const writes = workspace();
  queueNavHints({ "bomcad.purchasing.orderMissingParts": JSON.stringify(parts.slice(0, 2).map((p) =>
    ({ part_id: p.id, shortfall: "4", unit: "ea", plant_id: "P100" }))) });
  renderLive("valves", "enterprise_mfg", <InventoryRemnantsView section="purchasing" />, { capabilities: buyer });
  fireEvent.click((await place("Alpha Enclosures", "ENCL")).getByRole("button", { name: "Issue Purchase Order" }));
  const next = await place("Beta Boards", "BOARD");
  fireEvent.click(next.getByRole("button", { name: "Cancel" }));
  await waitFor(() => expect(screen.queryByTestId("new-po-modal")).toBeNull());
  expect(writes.map(({ body }) => body.vendor_id)).toEqual(["V-ALPHA"]);
});

it("leaves the supplier to the person when the parts' usual suppliers differ", async () => {
  workspace();
  renderLive("valves", "enterprise_mfg", <NewPurchaseOrder onClose={() => undefined} start={{ plant: "P100", lines: [
    { item_id: "ENCL", qty: 1 }, { item_id: "BOARD", qty: 1 },
  ] }} />, { capabilities: buyer });
  const drawer = within(await screen.findByTestId("new-po-modal"));
  await waitFor(() => expect(drawer.getByDisplayValue("Main board")).toBeInTheDocument());
  expect(drawer.getByLabelText("Supplier")).toHaveValue("");
  await waitFor(() => expect(drawer.getByLabelText("Supplier")).toHaveFocus());
});

it("shows the Subcontract toggle and foreign-currency exchange rate only when applicable", async () => {
  const writes = workspace();
  renderLive("valves", "enterprise_mfg", <NewPurchaseOrder onClose={() => undefined} start={{ plant: "P100", lines: [
    { item_id: "ENCL", qty: 5, unit_cost: "20" },
  ] }} />, { capabilities: buyer });
  const drawer = within(await screen.findByTestId("new-po-modal"));
  await waitFor(() => expect(drawer.getByLabelText("Supplier")).toHaveValue("Alpha Enclosures"));
  expect(drawer.queryByTestId("po-fx-rate-input")).toBeNull();
  expect(drawer.queryByText(/landed cost/i)).toBeNull();
  const subToggle = drawer.getByTestId("po-subcontract-toggle");
  expect(subToggle).not.toBeChecked();

  fireEvent.change(drawer.getByLabelText("Supplier"), { target: { value: "Stuttgart Anodize GmbH" } });
  expect(subToggle).toBeChecked();
  const fxInput = await drawer.findByTestId("po-fx-rate-input");
  fireEvent.change(fxInput, { target: { value: "1.12" } });
  expect(drawer.getByText(/\$112\.00 USD/)).toBeVisible();

  fireEvent.click(drawer.getByTestId("submit-new-po-btn"));
  await waitFor(() => expect(writes).toHaveLength(1));
  expect(writes[0].body).toMatchObject({
    vendor_id: "V-EURO",
    currency: "EUR",
    fx_rate_to_functional: "1.12",
    is_subcontract: true,
  });
  expect(writes[0].body).not.toHaveProperty("landed_cost_charges");
});
