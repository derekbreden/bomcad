import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { jsonResp, renderLive } from "../../test/liveView";
import { useState } from "react";
import { PropertiesInspector } from "../../components/PropertiesInspector";
import { MaterialsBomView } from "./MaterialsBomView";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

describe("BOM availability at the plant that builds it", () => {
  it("MaterialsBomView reads each component's stock at the BOM's plant and shows other plants as a transfer", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/master/vendors")) {
        return jsonResp({ ok: true, data: { items: [
          { id: "SUP1", archived: false, data: { id: "SUP1", name: "Coil Works" } },
        ] } });
      }
      if (url.pathname.endsWith("/master/boms")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "BOM-VALVE-P100",
                version: 1,
                archived: false,
                data: {
                  id: "BOM-VALVE-P100",
                  company: "US01",
                  plant_id: "P100",
                  parent_item_id: "VALVE",
                  revision: "A",
                  base_qty: "1",
                  lines: [
                    { component_item_id: "SPOOL", qty_per: "1", unit: "ea" },
                    { component_item_id: "COIL", qty_per: "2", unit: "ea" },
                  ],
                },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/master/items")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              { id: "SPOOL", version: 1, archived: false, data: { id: "SPOOL", sku: "SPOOL", name: "Spool Core", kind: "manufactured", base_unit: "ea", standard_unit_cost_6dp: "92.00" } },
              { id: "COIL", version: 1, archived: false, data: { id: "COIL", sku: "COIL", name: "Solenoid Coil", kind: "purchased", base_unit: "ea", standard_unit_cost_6dp: "36.50" } },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/ops/multi-plant-stock")) {
        return jsonResp({
          ok: true,
          data: {
            parts: [
              {
                part_id: "SPOOL",
                by_plant: [
                  { plant_id: "P100", unrestricted: "18", available: "18", net_atp: "-9",
                    open_demand_qty: "12", safety_stock: "15", open_po_qty: "0", in_transit_in: "0" },
                  { plant_id: "P200", unrestricted: "28", available: "28", transferable_qty: "13",
                    net_atp: "13", safety_stock: "15", open_po_qty: "0", in_transit_in: "0" },
                ],
                transfer_recommendations: [
                  { from_plant_id: "P200", to_plant_id: "P100", transferable_qty: "13", shortage_qty: "9", suggested_transfer_qty: "9" },
                ],
              },
              {
                part_id: "COIL",
                by_plant: [
                  { plant_id: "P100", unrestricted: "59", available: "55", reserved: "4", net_atp: "41",
                    safety_stock: "20", open_po_qty: "2", in_transit_in: "1", open_wo_qty: "3" },
                  { plant_id: "P200", unrestricted: "30", available: "30", safety_stock: "25",
                    net_atp: "5", transferable_qty: "5" },
                ],
                transfer_recommendations: [],
              },
            ],
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    function Workspace() {
      const [showBom, setShowBom] = useState(true);
      return <>
        <button onClick={() => setShowBom(!showBom)}>Switch view</button>
        {showBom && <MaterialsBomView />}
        <PropertiesInspector />
      </>;
    }
    renderLive("midwest-hydraulic", "enterprise_mfg", <Workspace />, {
      capabilities: { can_create_draft_po: true },
    });

    const spool = await screen.findByTestId("bom-stock-P100|SPOOL");
    expect(screen.getByLabelText("Build quantity")).toHaveValue(1);
    fireEvent.change(screen.getByLabelText("Build quantity"), { target: { value: "15" } });
    expect(await within(spool).findByText("18")).toBeInTheDocument();
    expect(within(spool).getByText("12 committed")).toBeInTheDocument();
    expect(within(spool).getByText("15 safety stock")).toBeInTheDocument();
    expect(spool).toHaveAttribute("data-label", "On hand");
    const usable = screen.getByTestId("bom-usable-P100|SPOOL");
    expect(usable).toHaveAttribute("data-label", "Usable");
    expect(within(usable).getByText("0")).toBeInTheDocument();
    expect(within(usable).getByText("9 short before build")).toBeInTheDocument();
    expect(within(usable).getByText("Suggested 9 from P200")).toBeInTheDocument();
    expect(within(spool.closest("tr")!).getByText("Short 15 ea").closest("td")).toHaveAttribute("data-label", "This build");
    const coil = within(screen.getByTestId("bom-stock-P100|COIL"));
    for (const label of ["59", "4 reserved", "20 safety stock", "2 on order", "1 in transit", "3 in production"]) {
      expect(coil.getByText(label)).toBeInTheDocument();
    }
    const coilUsable = within(screen.getByTestId("bom-usable-P100|COIL"));
    expect(coilUsable.getByText("41")).toBeInTheDocument();
    expect(coilUsable.getByText("5 transferable from P200")).toBeInTheDocument();
    expect(screen.getByTestId("bom-coverage")).toHaveTextContent("0 assemblies covered at P100");
    fireEvent.click(spool);
    const detail = within(await screen.findByTestId("properties-inspector"));
    for (const label of ["Balance before build", "-9 ea", "Usable", "0 ea", "Suggested transfer", "9 ea from P200"]) {
      expect(detail.getByText(label)).toBeInTheDocument();
    }
    fireEvent.click(detail.getByRole("button", { name: /Close Properties Inspector/ }));
    expect(screen.getByText("1 of 2 BOM lines short")).toBeInTheDocument();
    expect(screen.getByText("1 in-house line short")).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Build quantity"), { target: { value: "30" } });
    await waitFor(() => expect(screen.getByLabelText("Build quantity")).toHaveValue(30));
    fireEvent.click(screen.getByText("Switch view"));
    fireEvent.click(screen.getByText("Switch view"));
    await waitFor(() => expect(screen.getByLabelText("Build quantity")).toHaveValue(30));
    fireEvent.click(await screen.findByTestId("create-shortage-po-btn"));
    const drawer = within(await screen.findByTestId("new-po-modal"));
    expect(drawer.getByLabelText("Location / Plant")).toHaveValue("P100");
    expect(drawer.getByDisplayValue("COIL")).toBeInTheDocument();
    expect(drawer.getByDisplayValue("19")).toBeInTheDocument();
    expect(drawer.getByDisplayValue("36.50")).toBeInTheDocument();
    expect(drawer.getByLabelText("Supplier")).toHaveValue("");
  });
});
