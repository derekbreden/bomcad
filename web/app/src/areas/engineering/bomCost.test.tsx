import { afterEach, expect, it, vi } from "vitest";
import { fireEvent, screen, within } from "@testing-library/react";
import { PropertiesInspector } from "../../components/PropertiesInspector";
import { jsonResp, renderLive } from "../../test/liveView";
import { MaterialsBomView } from "./MaterialsBomView";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

async function openValve(options: {
  coilCost?: string;
  noCastingRecord?: boolean;
  noSpoolRecord?: boolean;
  castingAlsoRequired?: boolean;
  minimumLot?: string;
}) {
  const item = (id: string, kind: string, cost: string) => ({
    id, archived: false, data: { id, name: id, kind, standard_unit_cost_6dp: cost,
      plant_mrp: { P100: { min_lot_size: options.minimumLot ?? "0" } } },
  });
  const bom = (parent: string, components: string[]) => ({
    id: `BOM-${parent}`, archived: false, data: {
      id: `BOM-${parent}`, parent_item_id: parent, revision: "B", plant_id: "P100", base_qty: "1",
      lines: components.map((id) => ({ component_item_id: id, qty_per: id === "COIL" ? "2" : "1", unit: "ea" })),
    },
  });
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (path.endsWith("/master/boms")) return jsonResp({ ok: true, data: { items: [
      bom("VALVE", ["SPOOL", "COIL", ...(options.castingAlsoRequired ? ["CAST"] : [])]),
      bom("SPOOL", ["CAST"]),
    ] } });
    if (path.endsWith("/master/items")) return jsonResp({ ok: true, data: { items: [
      ...(options.noSpoolRecord ? [] : [item("SPOOL", "manufactured", "92.000000")]),
      ...(options.noCastingRecord ? [] : [item("CAST", "purchased", "48.000000")]),
      ...(options.coilCost === undefined ? [] : [item("COIL", "purchased", options.coilCost)]),
    ] } });
    if (path.endsWith("/master/vendors")) return jsonResp({ ok: true, data: { items: [
      { id: "SUP1", data: { id: "SUP1", name: "Coil Works" } },
    ] } });
    if (path.endsWith("/ops/multi-plant-stock")) return jsonResp({ ok: true, data: {
      parts: [{ part_id: "CAST", by_plant: [{ plant_id: "P100", unrestricted: "90", available: "90", net_atp: "90" }] }],
    } });
    return jsonResp({ ok: true, data: {} });
  });
  renderLive("valves", "enterprise_mfg", <><MaterialsBomView /><PropertiesInspector /></>, {
    capabilities: { can_create_draft_po: true },
  });
  await screen.findByTestId("bom-coverage");
  fireEvent.change(screen.getByLabelText("Build quantity"), { target: { value: "15" } });
}

it("keeps a missing replacement pending in the lines, assembly and inspector without assigning a source", async () => {
  await openValve({});
  const row = (await screen.findByTestId("bom-stock-P100|COIL")).closest("tr")!;
  const pending = within(row).getByText("Pending");
  expect(pending.closest("td")).toHaveAttribute("colspan", "2");
  expect(pending.closest("td")).toHaveAttribute("data-label", "Cost");
  expect(within(row).getByText("Open Master Data")).toBeEnabled();
  expect(row).not.toHaveTextContent(/Make|Buy|\$0\.00/);
  expect(screen.getByText("Cost pending for 15 units")).toBeInTheDocument();
  expect(screen.getByText("1 unpriced component")).toBeInTheDocument();
  expect(screen.queryByText("$92.00 each")).not.toBeInTheDocument();
  expect(screen.getByText("$1,380.00")).toBeInTheDocument();
  fireEvent.change(screen.getByLabelText("Build quantity"), { target: { value: "50" } });
  expect(await screen.findByText("Cost pending for 50 units")).toBeInTheDocument();
  fireEvent.click(row);
  const details = await screen.findByTestId("properties-inspector");
  expect(within(details).getByText("Pending")).toBeInTheDocument();
});

it("preserves an explicit zero price and never charges again for a casting inside a priced spool", async () => {
  await openValve({ coilCost: "0.000000" });
  const row = (await screen.findByTestId("bom-stock-P100|COIL")).closest("tr")!;
  expect(within(row).getAllByText("$0.00")).toHaveLength(2);
  expect(screen.getByText("$92.00 each")).toBeInTheDocument();
  expect(screen.queryByText(/Cost pending/)).not.toBeInTheDocument();
});

it("does not treat one casting as the price of a missing spool record", async () => {
  await openValve({ coilCost: "36.50", noSpoolRecord: true });
  expect(await screen.findByText("Cost pending for 15 units")).toBeInTheDocument();
  expect(screen.getByText("1 unpriced component")).toBeInTheDocument();
  expect(screen.getByText("$720.00")).toBeInTheDocument();
});

it("excludes an unpriced child already covered by a parent cost", async () => {
  await openValve({ coilCost: "36.50", noCastingRecord: true });
  expect(await screen.findByText("$165.00 each")).toBeInTheDocument();
  expect(screen.getByText("$2,475.00")).toBeInTheDocument();
  expect(within(screen.getByTestId("bom-stock-P100|CAST").closest("tr")!).getByText("Pending")).toBeInTheDocument();
});

it("counts only the extra casting when a part is also required outside a priced assembly", async () => {
  await openValve({ coilCost: "36.50", castingAlsoRequired: true });
  expect(await screen.findByText("$213.00 each")).toBeInTheDocument();
  expect(screen.getByText("$3,195.00")).toBeInTheDocument();
});

it("uses the order's minimum lot to price a purchase without inflating the assembly cost", async () => {
  await openValve({ coilCost: "36.50", minimumLot: "50" });
  expect(await screen.findByText("$165.00 each")).toBeInTheDocument();
  expect(screen.getByText(/\$1,825.00 to buy/)).toBeInTheDocument();
  fireEvent.click(screen.getByTestId("create-shortage-po-btn"));
  const drawer = within(await screen.findByTestId("new-po-modal"));
  expect(drawer.getByDisplayValue("50")).toBeInTheDocument();
  expect(drawer.getByDisplayValue("36.50")).toBeInTheDocument();
  expect(drawer.getByText("$1,825.00")).toBeInTheDocument();
});

it.each(["", "invalid"])("keeps an unavailable purchase cost (%j) out of the order", async (coilCost) => {
  await openValve({ coilCost });
  expect(await screen.findByText(/Purchase cost pending/)).toBeInTheDocument();
  fireEvent.click(screen.getByTestId("create-shortage-po-btn"));
  const drawer = within(await screen.findByTestId("new-po-modal"));
  fireEvent.change(drawer.getByLabelText("Supplier"), { target: { value: "Coil Works" } });
  const cost = drawer.getByLabelText(/^Unit Cost/);
  expect(cost).toHaveValue("");
  fireEvent.click(drawer.getByTestId("submit-new-po-btn"));
  expect(cost).toBeInvalid();
  expect(vi.mocked(globalThis.fetch).mock.calls.some(([, init]) => init?.method === "POST")).toBe(false);
});
