import { afterEach, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor } from "@testing-library/react";
import { jsonResp, renderLive } from "../../test/liveView";
import { InventoryRemnantsView } from "./InventoryRemnantsView";
import { PlanningApsView } from "./PlanningApsView";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

const capabilities = { can_edit_planning_params: true, can_post_stock: true };

it("keeps the actions with the filtered parts and requests only the suggested amount", async () => {
  const requests: unknown[] = [];
  const parts = ["CORE", "SEAL"];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (path.endsWith("/mrp/md07")) {
      return jsonResp({ ok: true, data: { cockpit: {
        rows: parts.map((part_id) => ({
          part_id, plant_id: "P100", mrp_controller: "M01",
          action_priority: "critical", exception_group_counts: { 4: 1 },
        })),
      } } });
    }
    if (path.endsWith("/mrp/md04")) {
      return jsonResp({ ok: true, data: {
        mrp: {
          exceptions: parts.map((part_id) => ({
            part_id, plant: "P100", kind: "expedite", sap_exception_group: 4,
            reference_id: `STO-${part_id}`, date: "2026-12-21", recommended_date: "2026-12-18",
            qty: "3", message: `Bring ${part_id} forward to 2026-12-18`,
          })),
        },
        other_plants_availability: parts.map((part_id) => ({
          part_id, plant_id: "P200", active_plant_id: "P100", unrestricted_qty: "20",
          net_available_qty: "5", recommended_expedite_qty: part_id === "CORE" ? "3" : "0",
        })),
      } });
    }
    if (path.endsWith("/transfers/expedite")) {
      requests.push(JSON.parse(String(init?.body)));
      return jsonResp({ ok: true, data: { transfer_id: "STO-123" } }, 201);
    }
    return jsonResp({ ok: true, data: { items: [], triage: [] } });
  });

  renderLive("midwest", "enterprise_mfg", <PlanningApsView />, { capabilities });
  expect(await screen.findByTestId("omdu-expedite-STO-SEAL")).toBeInTheDocument();
  const search = screen.getByLabelText("Search parts");
  fireEvent.change(search, { target: { value: "core" } });
  expect(screen.getByTestId("omdu-expedite-STO-CORE")).toBeInTheDocument();
  expect(screen.queryByTestId("omdu-expedite-STO-SEAL")).toBeNull();
  fireEvent.change(search, { target: { value: "" } });
  fireEvent.click(screen.getByTestId("planning-tab-md04"));
  expect(screen.queryByTestId("md04-expedite-transfer-SEAL-P200")).toBeNull();
  fireEvent.click(screen.getByTestId("md04-expedite-transfer-CORE-P200"));
  expect(await screen.findByText(/Transfer requested · STO-123/)).toBeInTheDocument();
  expect(requests).toEqual([expect.objectContaining({
    part_id: "CORE", from_plant_id: "P200", to_plant_id: "P100", qty: "3", dispatch_now: false,
  })]);
});

it("confirms the unshipped quantity, source and destination before posting a shipment", async () => {
  const shipments: unknown[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (path.endsWith("/multi-plant-stock")) {
      return jsonResp({ ok: true, data: {
        plants: [{ plant_id: "P100" }, { plant_id: "P200" }],
        parts: [],
        active_transfers: [{
          transfer_id: "STO-12", part_id: "SHAFT", status: "in_transit",
          from_plant_id: "P100", to_plant_id: "P200",
          qty_ordered: "10", qty_in_transit: "3", qty_received: "1", open_qty: "9",
        }],
      } });
    }
    if (path.endsWith("/transfers/STO-12/ship")) {
      shipments.push(JSON.parse(String(init?.body)));
    }
    return jsonResp({ ok: true, data: { items: [], positions: [] } });
  });
  renderLive("midwest", "enterprise_mfg", <InventoryRemnantsView section="stock" />, { capabilities });
  const ship = await screen.findByTestId("shelf-ship-sto-STO-12");
  fireEvent.click(ship);
  expect(screen.getByRole("dialog")).toHaveTextContent("Move 6 of SHAFT from P100 into transit to P200");
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  expect(shipments).toHaveLength(0);
  fireEvent.click(ship);
  fireEvent.click(screen.getByRole("button", { name: "Ship now" }));
  await waitFor(() => expect(shipments).toEqual([expect.objectContaining({ qty: "6" })]));
});
