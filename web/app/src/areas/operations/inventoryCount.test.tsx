import { act, cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { bomcadApi, BomcadApiError } from "../../api/client";
import { jsonResp, renderLive } from "../../test/liveView";
import { InventoryRemnantsView } from "./InventoryRemnantsView";
import { countDifference } from "./InventoryCount";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

const access = { can_post_stock: true, can_adjust_stock: true, can_edit_engineering_master: true };
const each = {
  part_id: "M8", base_unit: "ea", company: "US01", plant: "P1", storage_location: "Blue crate",
  on_hand: "45", reserved: "10", available: "35", unit_cost: "0.25", bucket: { kind: "unrestricted" },
};

function shelf(positions: Record<string, unknown>[], capabilities: Partial<typeof access> = access) {
  const items: unknown[] = [];
  const movements: Record<string, string>[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = new URL(String(input), "http://localhost");
    const data = JSON.parse(String(init?.body ?? "{}"));
    const ok = (value: unknown) => jsonResp({ ok: true, data: value });
    if (url.pathname.endsWith("/master/items")) {
      if (init?.method !== "POST") return ok({ items });
      const record = { id: data.id, data, version: 1, archived: false };
      items.push(record);
      return ok(record);
    }
    if (url.pathname.endsWith("/ledger/stock")) return ok({ positions });
    if (url.pathname.endsWith("/ledger/movements")) {
      movements.push(data);
      return ok({});
    }
    return ok({ items: [], parts: [], positions: [], active_transfers: [] });
  });
  renderLive("garage", "enterprise_mfg", <InventoryRemnantsView section="stock" />, { capabilities });
  return { items, movements };
}

const enter = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
const save = () => fireEvent.click(screen.getByTestId("save-inventory-count"));

it("keeps a cut length on the shelf and prices it in the unit the shop chose", async () => {
  const { items, movements } = shelf([]);
  await screen.findByText("Count your first item");
  enter("Item name", "Indigo fabric");
  enter("Location", "Cutting table");
  enter("Quantity counted", "3.75");
  enter("Unit cost (USD)", "6");
  expect(screen.getByRole("alert")).toHaveTextContent("whole quantity");
  expect(screen.getByTestId("save-inventory-count")).toBeDisabled();
  expect(items).toHaveLength(0);
  enter("Unit", "yd");
  expect(screen.getByLabelText("Unit cost (USD/yd)")).toHaveValue("6");
  enter("Selling price (USD/yd)", "4.66667");
  expect(screen.getByRole("alert")).toHaveTextContent("2 decimal places");
  expect(screen.getByTestId("save-inventory-count")).toBeDisabled();
  enter("Selling price (USD/yd)", "14");
  save();
  await waitFor(() => expect(movements).toHaveLength(1));
  expect(items).toMatchObject([{ data: { base_unit: "yd", default_sell_price: "14.00" } }]);
  expect(movements[0]).toMatchObject({ qty: "3.75", unit: "yd", unit_cost: "6" });
});

it("shows the first item immediately and retries a failed opening count without duplicating it", async () => {
  const { items, movements } = shelf([]);
  vi.spyOn(bomcadApi, "postStockMovement").mockRejectedValueOnce(new Error("Check the posting date."));
  await screen.findByText("Count your first item");
  enter("Item name", "M8 hex bolts");
  enter("Location", "Blue crate");
  enter("Quantity counted", "45");
  expect(screen.getByTestId("save-inventory-count")).toBeDisabled();
  enter("Unit cost (USD)", "0.25");
  enter("Selling price (USD)", "0.59");
  expect(screen.getByText("$11.25")).toBeVisible();
  save();
  expect(await screen.findByRole("alert")).toHaveTextContent("Item saved. Count unconfirmed.");
  save();
  await waitFor(() => expect(movements).toHaveLength(1));
  expect(items).toMatchObject([{ id: "M8-HEX-BOLTS", data: { name: "M8 hex bolts", standard_unit_cost_6dp: "0.25", default_sell_price: "0.59" } }]);
  expect(movements[0]).toMatchObject({
    movement_type: "561", reference: "OPENING", part_id: "M8-HEX-BOLTS", qty: "45", storage_location: "Blue crate", unit_cost: "0.25",
    expected_on_hand: "0", expected_reserved: "0",
  });
});

it("uses the count variance for extra items found after opening the books", async () => {
  const { movements } = shelf([]);
  await screen.findByText("Count your first item");
  enter("Item name", "Extra washers");
  enter("Location", "Blue crate");
  enter("Quantity counted", "5");
  enter("Unit cost (USD)", "0.20");
  fireEvent.change(screen.getByLabelText("Why are you adding this stock?"), { target: { value: "found" } });
  save();
  await waitFor(() => expect(movements).toHaveLength(1));
  expect(movements[0]).toMatchObject({ movement_type: "701", reference: "COUNT", qty: "5" });
});

it("finds a shelf by location and subtracts from physical stock for that plant and lot alone", async () => {
  const { movements } = shelf([
    { ...each, lot_id: "B" }, { ...each, lot_id: "C", on_hand: "9" },
    { ...each, bucket: { kind: "quarantine" }, on_hand: "12", available: "0" },
    { ...each, plant: "P2", on_hand: "80", storage_location: "Shop" },
  ], { can_post_stock: true, can_adjust_stock: true });
  const row = await screen.findByTestId("shelf-row-M8");
  expect(screen.queryByTestId("shelf-add-item")).toBeNull();
  expect(row).toHaveTextContent("Blue crate");
  enter("Filter stock by plant", "P1");
  enter("Find a part or location", "blue");
  fireEvent.click(screen.getByTestId("shelf-count-M8"));
  const lot = screen.getByRole("option", { name: /Lot B/ }) as HTMLOptionElement;
  expect(screen.getByLabelText("Count at")).toHaveValue("");
  expect(screen.getByLabelText("Quantity counted (ea)")).toBeDisabled();
  enter("Count at", lot.value);
  enter("Quantity counted (ea)", "8");
  expect(screen.getByTestId("save-inventory-count")).toBeDisabled();
  enter("Quantity counted (ea)", "40");
  expect(screen.getByText("-5 ea")).toBeVisible();
  save();
  await waitFor(() => expect(movements).toHaveLength(1));
  expect(movements[0]).toMatchObject({
    plant: "P1", lot_id: "B", qty: "-5", movement_type: "702", storage_location: "Blue crate",
    expected_on_hand: "45", expected_reserved: "10",
  });
  expect(movements[0]).not.toHaveProperty("unit_cost");
});

it("requires a fresh count after stock changes and skips posting a matching balance", async () => {
  const rows = [{ ...each }];
  const { movements } = shelf(rows);
  fireEvent.click(await screen.findByTestId("shelf-count-M8"));
  enter("Quantity counted (ea)", "40");
  rows[0] = { ...each, on_hand: "42", available: "32" };
  save();
  expect(await screen.findByRole("alert")).toHaveTextContent("stock changed");
  expect(screen.getByLabelText("Quantity counted (ea)")).toHaveValue("");
  enter("Quantity counted (ea)", "42");
  save();
  await screen.findByText("Count matches the shelf");
  expect(movements).toEqual([]);
});

it("rechecks a conflict at commit and never retries the original adjustment automatically", async () => {
  const rows = [{ ...each }];
  const { movements } = shelf(rows);
  const post = vi.spyOn(bomcadApi, "postStockMovement").mockImplementationOnce(async () => {
    rows[0] = { ...each, on_hand: "48", available: "38" };
    throw new BomcadApiError(409, "CONFLICT", "Stock changed.");
  });
  fireEvent.click(await screen.findByTestId("shelf-count-M8"));
  enter("Quantity counted (ea)", "40");
  save();
  expect(await screen.findByRole("alert")).toHaveTextContent("stock changed");
  expect(post).toHaveBeenCalledTimes(1);
  expect(screen.getByLabelText("Quantity counted (ea)")).toHaveValue("");
  expect(screen.getByTestId("save-inventory-count")).toBeDisabled();
  enter("Quantity counted (ea)", "47");
  save();
  await waitFor(() => expect(movements).toHaveLength(1));
  expect(movements[0]).toMatchObject({ expected_on_hand: "48", expected_reserved: "10", qty: "-1" });
});

it("keeps viewing stock independent of posting permission", async () => {
  shelf([each], { can_edit_engineering_master: true, can_post_stock: false, can_adjust_stock: false });
  await screen.findByTestId("shelf-row-M8");
  expect(screen.queryByTestId("shelf-count-M8")).toBeNull();
  expect(screen.queryByTestId("shelf-add-item")).toBeNull();
});

it("hides stock counts from a cashier who can sell stock without adjustment rights", async () => {
  shelf([each], { can_post_stock: true, can_adjust_stock: false });
  await screen.findByTestId("shelf-row-M8");
  expect(screen.queryByTestId("shelf-count-M8")).toBeNull();
  expect(screen.queryByTestId("shelf-add-item")).toBeNull();
});

it("refreshes the visible shelf only when every count input succeeds for the same view", async () => {
  const rows = [{ ...each }];
  shelf(rows, { can_post_stock: false });
  const row = await screen.findByTestId("shelf-row-M8");
  const refresh = screen.getByRole("button", { name: "Refresh stock" });
  await screen.findByText(/Last stock check/);
  enter("Find a part or location", "blue");
  expect(row).toHaveTextContent("35 ea");
  rows[0] = { ...each, on_hand: "43", available: "33" };

  vi.spyOn(bomcadApi, "getMultiPlantStock").mockRejectedValueOnce(new Error("Stock unavailable."));
  fireEvent.click(refresh);
  expect(await screen.findByText("Couldn’t refresh stock. Counts may be out of date.")).toBeVisible();
  expect(row).toHaveTextContent("35 ea");

  let finishRead: (() => void) | undefined;
  vi.spyOn(bomcadApi, "getStockLedger").mockImplementationOnce(() => new Promise(resolve => {
    finishRead = () => resolve({ positions: rows });
  }));
  fireEvent.click(refresh);
  expect(refresh).toBeDisabled();
  expect(screen.getByText("Checking stock…")).toBeVisible();
  enter("Find a part or location", "M8");
  expect(screen.getByText("Counts may be out of date. Refresh stock to check this view.")).toBeVisible();
  await act(async () => { finishRead?.(); });
  expect(row).toHaveTextContent("35 ea");

  fireEvent.click(refresh);
  await screen.findByText(/Last stock check/);
  expect(row).toHaveTextContent("33 ea");
  expect(screen.getByLabelText("Find a part or location")).toHaveValue("M8");
});

it("keeps fractional counts exact", () => {
  expect(countDifference("0.3", "0.10")).toBe("0.2");
  expect(countDifference("0", "1.000001")).toBe("-1.000001");
  expect(countDifference("12.0", "12")).toBe("0");
  expect(countDifference("-1", "1")).toBe("");
});

it("receives into a chosen bin without requiring a purchase order or a bill of materials", async () => {
  const {movements} = shelf([each, {...each, plant: "P2", storage_location: "Shop", on_hand: "22"}]);
  fireEvent.click(await screen.findByTestId("shelf-receive-stock-btn"));
  expect(screen.getByLabelText("Plant")).toHaveValue("");
  enter("Plant", "P2");
  expect(screen.getByLabelText("Storage Location")).toHaveValue("Shop");
  enter("Unit cost (USD)", "0.50");
  enter("Quantity", "8");
  expect(screen.getByText("22 → 30 ea")).toBeVisible();
  fireEvent.click(screen.getByTestId("submit-stock-movement-btn"));
  await waitFor(() => expect(movements).toHaveLength(1));
  expect(movements[0]).toMatchObject({
    plant: "P2", storage_location: "Shop", part_id: "M8", qty: "8", unit_cost: "0.50", movement_type: "101",
  });
});
