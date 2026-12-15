import { afterEach, expect, it, vi } from "vitest";
import { screen, within } from "@testing-library/react";
import { jsonResp, renderLive } from "../../test/liveView";
import { EcoDetailDrawer } from "./EcoDetailDrawer";

afterEach(() => { vi.restoreAllMocks(); });

function openKitChange(cost: string | null, lead: number | null, order = {
  cost, margin: cost, ships: lead == null ? null : "2026-12-15",
}) {
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const url = new URL(String(input), "http://localhost");
    const data = url.pathname.endsWith("/ecm/ecos/ECO-KIT/detail") ? {
      eco: { eco_id: "ECO-KIT", part_id: "VALVE", from_rev: "A", to_rev: "B", title: "Add test kit", status: "draft" },
      current_bom_lines: [{ component_item_id: "SPOOL", qty_per: "1", unit: "ea", operation_seq: 10 }],
      open_work_orders: [{ id: "WO-12", item_id: "VALVE", revision: "A", qty_ordered: "12", status: "released" }],
      before_bom: [],
      after_bom: [{ component_part_id: "KIT", qty: { value: "1", unit: "ea" }, unit_cost: cost }],
      special_order_impact: {
        missing_cost_parts: cost == null ? ["KIT"] : [],
        missing_lead_time_parts: lead == null ? ["KIT"] : [],
        material_cost_delta_per_unit: cost,
        estimated_slip_days: lead,
        total_cost_delta_across_orders: order.cost,
        total_margin_delta_across_orders: order.margin,
        impacted_sales_orders: [{
          sales_order_id: "SO-1", customer_name: "Northstar Heavy Equipment Inc.", impacted_qty: "30", requested_date: "2026-12-15",
          total_cost_delta: order.cost, margin_delta: order.margin,
          delivery_slip_days: lead, revised_projected_ship_date: order.ships,
          slip_breakdown: { short_components: [{ part_id: "KIT", shortage_qty: "30", lead_time_days: lead }] },
        }],
      },
    } : {};
    return jsonResp({ ok: true, data });
  });
  renderLive("valves", "enterprise_mfg",
    <EcoDetailDrawer ecoId="ECO-KIT" onClose={vi.fn()} onOpenImplement={vi.fn()} workflows={[]} members={[]} liveItems={[]} />);
}

it("keeps phone labels with the component, order amounts and both ship dates", async () => {
  openKitChange("2.50", 4, { cost: "75.00", margin: "-75.00", ships: "2026-12-19" });
  const row = await screen.findByTestId("eco-impact-so-row-SO-1");
  const bom = screen.getByTestId("eco-bom-routing-section");
  const [released, proposed] = within(bom).getAllByRole("table");
  for (const table of [released, proposed, row.closest("table")]) expect(table).toHaveClass("stack-on-phone");
  expect(released.querySelector(".lead-on-phone")).toHaveTextContent("SPOOL");
  expect(released.querySelector('[data-label="Operation"]')).toHaveTextContent("10");
  expect(proposed.querySelector(".lead-on-phone")).toHaveTextContent("KIT");
  expect(proposed.querySelector('[data-label="After qty"]')).toHaveTextContent("1 ea");
  expect(proposed.querySelector('[data-label="Unit cost"]')).toHaveTextContent("$2.50");
  expect(proposed.querySelector('[data-label="Cost change"]')).toHaveTextContent("+$2.50");
  expect(row.querySelector(".lead-on-phone")).toHaveTextContent("Northstar Heavy Equipment Inc.");
  expect(row.querySelector('[data-label="Qty"]')).toHaveTextContent("30");
  expect(row.querySelector('[data-label="Cost change"]')).toHaveTextContent("+$75.00");
  expect(row.querySelector('[data-label="Margin change"]')).toHaveTextContent("−$75.00");
  expect(row).toHaveTextContent("Requested 2026-12-15");
  expect(row).toHaveTextContent(/Revised ship date\s*2026-12-19/);
  expect(row).toHaveTextContent("4 days later");
  expect(screen.getByTestId("eco-direct-build-wos")).toHaveTextContent(/WO-12.*VALVE.*Rev A.*12.*Released/);
});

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
