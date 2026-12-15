import { afterEach, expect, it, vi } from "vitest";
import { screen, within } from "@testing-library/react";
import { jsonResp, renderLive } from "../../test/liveView";
import { EcoDetailDrawer } from "./EcoDetailDrawer";

afterEach(() => { vi.restoreAllMocks(); });

function openKitChange(cost: string | null, lead: number | null) {
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const url = new URL(String(input), "http://localhost");
    const data = url.pathname.endsWith("/ecm/ecos/ECO-KIT/detail") ? {
      eco: { eco_id: "ECO-KIT", part_id: "VALVE", from_rev: "A", to_rev: "B", title: "Add test kit", status: "draft" },
      before_bom: [],
      after_bom: [{ component_part_id: "KIT", qty: { value: "1", unit: "ea" }, unit_cost: cost }],
      special_order_impact: {
        missing_cost_parts: cost == null ? ["KIT"] : [],
        missing_lead_time_parts: lead == null ? ["KIT"] : [],
        material_cost_delta_per_unit: cost,
        estimated_slip_days: lead,
        total_cost_delta_across_orders: cost,
        total_margin_delta_across_orders: cost,
        impacted_sales_orders: [{
          sales_order_id: "SO-1", impacted_qty: "30", requested_date: "2026-12-15",
          total_cost_delta: cost, margin_delta: cost,
          delivery_slip_days: lead, revised_projected_ship_date: lead == null ? null : "2026-12-15",
          slip_breakdown: { short_components: [{ part_id: "KIT", shortage_qty: "30", lead_time_days: lead }] },
        }],
      },
    } : {};
    return jsonResp({ ok: true, data });
  });
  renderLive("valves", "enterprise_mfg",
    <EcoDetailDrawer ecoId="ECO-KIT" onClose={vi.fn()} onOpenImplement={vi.fn()} workflows={[]} members={[]} liveItems={[]} />);
}

it("keeps the order and shortage visible when the added part has no price or lead time", async () => {
  openKitChange(null, null);
  const orders = await screen.findByTestId("eco-special-order-impact-section");
  expect(orders).toHaveTextContent("Enter the standard cost for KIT");
  expect(orders).toHaveTextContent("Confirm the lead time for KIT");
  expect(orders).toHaveTextContent("Short 30 KIT");
  expect(orders).toHaveTextContent("Estimate pending");
  expect(orders).not.toHaveTextContent(/\$0\.00|Ships on time|0 days/);
  expect(screen.getByTestId("eco-bom-diff-section")).toHaveTextContent("Not priced");
  expect(within(orders).getAllByText("Pending")).toHaveLength(2);
});

it("distinguishes a recorded zero cost from an unknown delivery date", async () => {
  openKitChange("0.00", null);
  const orders = await screen.findByTestId("eco-special-order-impact-section");
  expect(orders).toHaveTextContent("$0.00");
  expect(orders).toHaveTextContent("Estimate pending");
  expect(orders).not.toHaveTextContent("Enter the standard cost");
  expect(screen.getByTestId("eco-bom-diff-section")).toHaveTextContent("$0.00");
});
