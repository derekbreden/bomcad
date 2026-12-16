import { afterEach, expect, it, vi } from "vitest";
import { fireEvent, screen, within } from "@testing-library/react";
import { jsonResp, renderLive } from "../../test/liveView";
import { PropertiesInspector } from "../../components/PropertiesInspector";
import { PlanningApsView } from "./PlanningApsView";
import { balanceStatus, receiptUse, stockGap } from "./planningStock";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

function openPlan(canRelease = true, blocker?: string) {
  const requests: unknown[] = [];
  const date = "2028-02-15";
  const make = { id: "PLO-VALVE-01", part_id: "VALVE", kind: "make", qty: "14", due_date: date, start_date: "2028-02-10" };
  const move = { id: "PLO-CORE-01", part_id: "CORE", kind: { transfer: { source_plant: "B" } },
    qty: "20", due_date: "2028-02-21", start_date: "2028-02-16" };
  const entries = [
    { part_id: "VALVE", safety_stock: "10", order: make, gap: "14", group: 7, demand: "-30", remaining: "-4" },
    { part_id: "CORE", safety_stock: "15", order: move, gap: "9", group: 8, demand: "-12", remaining: "6" },
  ];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (init?.method === "POST") {
      requests.push(JSON.parse(String(init.body)));
      return jsonResp({ ok: true, data: { entity_kind: "stock_transfer_order", created_order_id: "STO-1",
        document: { due_date: "2028-02-23" } } });
    }
    if (path.endsWith("/mrp/md07")) return jsonResp({ ok: true, data: { cockpit: {
      rows: entries.map(({ part_id, safety_stock, group }) => ({
        plant_id: "A", part_id, safety_stock, action_priority: "critical", exception_group_counts: { [group]: 1 },
      })),
    } } });
    if (path.endsWith("/mrp/md04")) return jsonResp({ ok: true, data: {
      transfer_blockers: blocker ? { [move.id]: blocker } : {},
      mrp: {
        planned_orders: [make, move],
        firmed_order_ids: [move.id],
        exceptions: entries.map(({ part_id, group, gap, order }) => ({
          part_id, date, plant: "A", kind: "safety_stock_breach", sap_exception_group: group, qty: gap, reference_id: order.id,
        })),
        md04_by_key: entries.map(({ part_id, safety_stock, order, demand, remaining }) => ({
          value: { part_id, safety_stock, plant: "A", rows: [
            { date, kind: { independent_demand: "sales_order" }, reference_id: part_id === "VALVE" ? "SO-123-L1" : make.id,
              change_qty: demand, available_qty: remaining },
            { date: order.due_date, kind: { planned_order: order.kind }, reference_id: order.id,
              change_qty: order.qty, available_qty: String(Number(remaining) + Number(order.qty)) },
          ] },
        })),
      },
      other_plants_availability: entries.map(({ part_id, gap }) => ({
        part_id, active_plant_id: "A", plant_id: "B", active_plant_shortage_qty: gap, recommended_expedite_qty: "0",
      })),
    } });
    return jsonResp({ ok: true, data: { items: [], triage: [] } });
  });
  renderLive("valves", "enterprise_mfg", <><PlanningApsView /><PropertiesInspector /></>, {
    capabilities: { can_edit_planning_params: true, can_release_production: canRelease },
  });
  return requests;
}

it("distinguishes a reserve breach from the existing transfer and converts the reviewed order", async () => {
  const requests = openPlan();
  const transfer = await screen.findByRole("button", { name: "Transfer 20" });
  const row = transfer.closest("tr")!;
  expect(row).toHaveTextContent("9 below safety stock");
  expect(row).toHaveTextContent("6 left against a safety stock target of 15");
  expect(within(row).getByText("20")).toBeInTheDocument();
  fireEvent.click(transfer);
  const review = screen.getByRole("dialog");
  expect(review).toHaveTextContent("B to A");
  expect(review).toHaveTextContent("Feb 21, 2028");
  fireEvent.click(within(review).getByText("Cancel"));
  expect(requests).toHaveLength(0);
  fireEvent.click(transfer);
  fireEvent.click(within(screen.getByRole("dialog")).getByText("Transfer 20"));
  expect(await screen.findByText(/20 of CORE at A, due Feb 23, 2028/)).toBeInTheDocument();
  expect(requests).toEqual([expect.objectContaining({
    reference_id: "PLO-CORE-01", quantity: "20", target_date: "2028-02-21", action: "create_order",
  })]);
});

it("keeps demand, safety stock and the proposed build distinct in Inspect and the transfer panel", async () => {
  const requests = openPlan();
  const build = await screen.findByRole("button", { name: "Build 14" });
  expect(build.closest("tr")).toHaveTextContent("4 for demand + 10 for safety stock");
  const valve = screen.getByText("VALVE", { selector: ".lead-on-phone .mono" }).closest("tr")!;
  fireEvent.click(within(valve).getByText("Inspect"));
  const table = within(await screen.findByTestId("supply-demand-table"));
  const sale = (await table.findByText("SO-123-L1")).closest("tr")!;
  expect(table.getAllByRole("row")).toHaveLength(3);
  expect(sale).toHaveTextContent("Short 4");
  expect(sale).not.toHaveTextContent("Balanced");
  expect(screen.getByTestId("md04-multi-plant-panel")).toHaveTextContent("4 for demand + 10 for safety stock");
  expect(screen.getByTestId("md04-multi-plant-panel")).not.toHaveTextContent("Short 14");
  fireEvent.click(table.getByText("Build 14"));
  expect(screen.getByRole("dialog")).toHaveTextContent("4 for demand + 10 for safety stock");
  fireEvent.click(screen.getByText("Cancel"));
  expect(requests).toHaveLength(0);
  fireEvent.click(sale);
  expect(screen.getByTestId("properties-inspector")).toHaveTextContent("Short 4");
  fireEvent.click(screen.getByTestId("planning-tab-md07"));
  expect(screen.getByLabelText("Search parts")).toHaveValue("");
  expect(screen.getByLabelText("Plant")).toHaveValue("");
});

it("keeps fractional quantities and a negative balance visible even without a matching exception", () => {
  expect(receiptUse(20, 26, 15)).toBe("9 for safety stock + 11 above target");
  expect(receiptUse(14, 10, 10)).toBe("4 for demand + 10 for safety stock");
  expect(receiptUse(3, 15, 15)).toBe("3 for safety stock");
  expect(stockGap(1.1, 0.9).detail).toBe("0.2 for demand + 0.9 for safety stock");
  const projected = { mrpElement: "SalesOrder", exception: null, projectedAvail: -4 };
  expect(balanceStatus(projected)).toEqual({ tone: "red", label: "Short 4" });
  expect(balanceStatus({ ...projected, projectedAvail: 6, safetyStock: 15 })).toEqual({
    tone: "orange", label: "9 below safety stock",
  });
  expect(balanceStatus({ ...projected, projectedAvail: 0 }).tone).toBe("green");
});

it("offers to firm a make proposal when the planner cannot create work orders", async () => {
  const requests = openPlan(false);
  const firm = await screen.findByRole("button", { name: "Firm 14" });
  expect(screen.queryByText("Build 14")).toBeNull();
  fireEvent.click(firm);
  expect(screen.getByRole("dialog")).toHaveTextContent("Firm 14?");
  fireEvent.click(screen.getByText("Cancel"));
  expect(requests).toHaveLength(0);
  fireEvent.click(screen.getByTestId("planning-tab-md04"));
  const table = within(await screen.findByTestId("supply-demand-table"));
  expect(await table.findByRole("button", { name: "Firm order" })).toBeInTheDocument();
  expect(table.queryByRole("button", { name: "Build 14" })).toBeNull();
  expect(table.queryByLabelText("Select PLO-VALVE-01")).toBeNull();
});

it("checks a plan against source commitments before creating a warehouse request", async () => {
  const requests = openPlan(true, "B can send 13 of CORE.");
  fireEvent.click(await screen.findByRole("button", { name: "Check stock" }));
  const dialog = screen.getByRole("dialog");
  expect(within(dialog).getByRole("alert")).toHaveTextContent("B can send 13 of CORE.");
  expect(within(dialog).getByRole("button", { name: "Transfer 20" })).toBeDisabled();
  expect(requests).toHaveLength(0);
});
