import { afterEach, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { jsonResp, renderLive } from "../../test/liveView";
import { resolveRouteTarget } from "../../lib/routing";
import { emitNavHints } from "../../lib/navHints";
import { useAppState } from "../../state/AppStateContext";
import { MaterialsBomView } from "./MaterialsBomView";
import { ChangesEcoView } from "./ChangesEcoView";
import { nextRevisionLabel } from "./ecoDraft";

afterEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  vi.restoreAllMocks();
});

function Engineering() {
  const { destination } = useAppState();
  return destination === "eng.eco" ? <ChangesEcoView /> : <MaterialsBomView />;
}

function setup({ edit = true, price = "2.50", missingOrders = false } = {}) {
  const writes: unknown[] = [];
  const item = (id: string, cost: string) => ({ id, data: {
    id, name: id, company: "US01", base_unit: "ea", kind: "purchased", standard_unit_cost_6dp: cost,
  } });
  const bom = (id: string, component: string, qty: string) => ({ id, data: {
    id, parent_item_id: id, company: "US01", revision: "C", plant_id: "A1", base_qty: "1",
    lines: [{ component_item_id: component, unit: "ea", qty_per: qty }],
  } });
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const ok = (data: unknown) => jsonResp({ ok: true, data });
    if (init?.method && init.method !== "GET") {
      const body = JSON.parse(String(init.body));
      writes.push(body);
      return ok({ eco: body });
    }
    if (path.endsWith("/master/items")) return ok({ items: [
      item("CORE", price), item("CLIP", "0.20"), item("UNIT", "95"), item("DOWEL", "3.00"),
    ] });
    if (path.endsWith("/master/boms")) return ok({ items: [bom("UNIT", "CORE", "2"), bom("CORE", "CLIP", "4")] });
    if (path.endsWith("/ops/multi-plant-stock")) return ok({ parts: [
      { part_id: "CORE", by_plant: [{ plant_id: "A1", net_atp: "25" }] },
      { part_id: "CLIP", by_plant: [{ plant_id: "A1", net_atp: "92" }] },
    ] });
    if (path.endsWith("/where-used")) {
      if (missingOrders) return jsonResp({}, 403);
      const parent = (bom_id: string, so: string, wo: string) => ({
        bom_id, depth: 1, parent_part_id: bom_id, open_sales_orders: 1, open_work_orders: 1,
        open_sales_order_ids: [so], open_work_order_ids: [wo],
      });
      return ok({ parents: path.endsWith("/UNIT/where-used") ? [parent("SET", "SO1", "WO2")] :
        [parent("UNIT", "SO1", "WO1"), parent("UNRELATED", "SO3", "WO3")] });
    }
    return ok({});
  });
  renderLive("fabrication", "enterprise_mfg", <Engineering />, { capabilities: { can_edit_engineering_master: edit } });
  return writes;
}

const change = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });

it("recalculates the entire assembly, limits affected orders to this branch, and carries one proposed change into a draft", async () => {
  const writes = setup();
  fireEvent.click(await screen.findByRole("button", { name: "Preview change" }));
  const drawer = await screen.findByRole("dialog", { name: "Preview change" });
  change("Study batch", "10");
  fireEvent.click(within(drawer).getByRole("button", { name: "Increase proposed quantity by one" }));
  expect(drawer).toHaveTextContent("$50.00");
  expect(drawer).toHaveTextContent("$75.00");
  expect(drawer).toHaveTextContent("+$25.00");
  expect(drawer).toHaveTextContent("Short 5");
  expect(drawer).toHaveTextContent("Short 28");
  expect(await within(drawer).findByText("WO2")).toBeVisible();
  expect(within(drawer).getAllByText("SO1")).toHaveLength(1);
  expect(drawer).toHaveTextContent("WO1");
  expect(drawer).not.toHaveTextContent(/SO3|WO3/);
  fireEvent.click(within(drawer).getByRole("button", { name: "Draft ECO" }));
  expect(await screen.findByLabelText("From Revision")).toHaveValue("C");
  expect(screen.getByLabelText("To Revision")).toHaveValue("D");
  expect(screen.getByLabelText("Manufacturing Process")).toHaveValue("assembly");
  expect(screen.getByLabelText("Part ID")).toHaveValue("UNIT");
  expect(screen.getByLabelText("Component Part ID")).toHaveValue("CORE");
  expect(writes).toHaveLength(0);
  fireEvent.click(screen.getByRole("button", { name: "Create ECO" }));
  await waitFor(() => expect(writes).toHaveLength(1));
  expect(writes[0]).toMatchObject({
    part_id: "UNIT", from_rev: "C", to_rev: "D", process_kind: "assembly",
    reason: expect.stringContaining("+$25.00"),
    bom_changes: [expect.objectContaining({ action: "change_qty", part_id: "CORE", qty_per: "3", unit: "ea" })],
  });
  expect(writes[0]).toMatchObject({ reason: expect.stringContaining("CLIP · Short 28") });
});

it.each([["C", "D"], ["Z", "AA"], ["AZ", "BA"], ["AA", "AB"], ["009", "010"], ["R-07", "R-08"]])(
  "suggests the next revision after %s", (current, next) => {
    expect(nextRevisionLabel(current)).toBe(next);
  },
);

it("makes a study link usable in read-only mode, without silently repricing unknown parts or promising unavailable orders", async () => {
  const { destination, navHints } = resolveRouteTarget("#engineering/materials?tab=change");
  expect(destination).toBe("eng.materials");
  emitNavHints(navHints!);
  const writes = setup({ edit: false, price: "", missingOrders: true });
  const drawer = await screen.findByRole("dialog", { name: "Preview change" });
  change("Proposed quantity", "3");
  expect(drawer).toHaveTextContent("Cost pending");
  expect(drawer).not.toHaveTextContent("$0.00");
  expect(await within(drawer).findByText(/Couldn’t check open orders/)).toBeVisible();
  expect(within(drawer).queryByRole("button", { name: "Draft ECO" })).toBeNull();
  fireEvent.click(within(drawer).getByRole("button", { name: "Close" }));
  expect(screen.getByLabelText("Build quantity")).toHaveValue(1);
  expect(writes).toHaveLength(0);
});

it("requires a real change and previews a replacement at its own price without carrying over the old part's children", async () => {
  const writes = setup();
  fireEvent.click(await screen.findByRole("button", { name: "Preview change" }));
  const drawer = await screen.findByRole("dialog", { name: "Preview change" });
  const save = within(drawer).getByRole("button", { name: "Draft ECO" });
  expect(save).toBeDisabled();
  change("Proposed component", "DOWEL");
  expect(drawer).toHaveTextContent("$6.00");
  expect(drawer).toHaveTextContent("+$1.00");
  change("Proposed quantity", "0");
  expect(save).toBeDisabled();
  change("Proposed quantity", "4");
  fireEvent.click(save);
  fireEvent.click(await screen.findByRole("button", { name: "Create ECO" }));
  await waitFor(() => expect(writes).toHaveLength(1));
  expect(writes[0]).toMatchObject({ bom_changes: [expect.objectContaining({
    action: "replace_part", part_id: "CORE", replacement_part_id: "DOWEL", qty_per: "4",
  })] });
});
