import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor } from "@testing-library/react";
import { jsonResp, renderLive } from "../../test/liveView";
import { useState } from "react";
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
                  { plant_id: "P100", available: "18", net_atp: "-9", open_po_qty: "0", in_transit_in: "0" },
                  { plant_id: "P200", available: "28", net_atp: "13", open_po_qty: "0", in_transit_in: "0" },
                ],
                transfer_recommendations: [
                  { from_plant_id: "P200", to_plant_id: "P100", transferable_qty: "13", shortage_qty: "9", suggested_transfer_qty: "9" },
                ],
              },
              {
                part_id: "COIL",
                by_plant: [{ plant_id: "P100", available: "55", net_atp: "41", open_po_qty: "0", in_transit_in: "0" }],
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
      </>;
    }
    renderLive("midwest-hydraulic", "enterprise_mfg", <Workspace />, {
      capabilities: { can_create_draft_po: true },
    });

    const spool = await screen.findByTestId("bom-stock-P100|SPOOL");
    await waitFor(() => expect(spool.textContent).toContain("ATP -9"));
    expect(spool.textContent).toContain("18");
    expect(spool.textContent).not.toContain("46");
    expect(spool.textContent).toContain("9 from P200 by transfer");
    const coil = screen.getByTestId("bom-stock-P100|COIL");
    expect(coil.textContent).toContain("55");
    expect(coil.textContent).not.toContain("ATP");
    expect(screen.getByTestId("bom-coverage").textContent).toContain("0 assemblies from stock at P100");
    expect(document.body.textContent).toContain("1 of 2 components short");
    fireEvent.change(screen.getByLabelText("Build quantity"), { target: { value: "30" } });
    await waitFor(() => expect(screen.getByLabelText("Build quantity")).toHaveValue(30));
    fireEvent.click(screen.getByText("Switch view"));
    fireEvent.click(screen.getByText("Switch view"));
    await waitFor(() => expect(screen.getByLabelText("Build quantity")).toHaveValue(30));
    fireEvent.click(await screen.findByTestId("create-shortage-po-btn"));
    const submit = screen.getByTestId("confirm-create-shortage-po-btn");
    expect(submit).toBeDisabled();
    const vendor = await screen.findByRole("option", { name: /Coil Works/ });
    fireEvent.change(vendor.parentElement!, { target: { value: "SUP1" } });
    expect(submit).toBeEnabled();
  });
});
