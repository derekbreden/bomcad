import { expect, it } from "vitest";
import { shelfAvailability, stockLabel } from "./shelfAvailability";

const shop = {
  plant_id: "Shop", plant_name: "Shop", unrestricted: "3", quarantined: "0", reserved: "0",
  in_transit_in: "0", in_transit_out: "0", open_po_qty: "0", open_demand_qty: "2", safety_stock: "1",
  available: "3", transferable_qty: "0", net_atp: "0",
  customer_orders: [{ order_id: "SO-1", customer: "Sam", quantity: "1" }],
};

it("counts only free stock at each location and keeps work demand separate from a customer's order", () => {
  const remote = { ...shop, plant_id: "Depot", transferable_qty: "8", open_demand_qty: "0", safety_stock: "0", customer_orders: [] };
  const counts = [{ plant: "Shop", available: 3 }, { plant: "Depot", available: 2 }];
  const available = shelfAvailability(counts, [shop, remote]);
  expect(available).toMatchObject({
    free: 2, buffer: 1, other: 1, needed: 2, orders: [{ plant: "Shop", customer: "Sam", quantity: "1" }],
  });
  const row = { availability: shelfAvailability(counts.slice(0, 1), [shop]), onHand: 3, quarantined: 0, status: "out_of_stock" } as const;
  expect(row.availability.free).toBe(0);
  expect(stockLabel(row)).toBe("Committed");
  expect(stockLabel({ ...row, onHand: 0 })).toBe("Out of stock");
  expect(stockLabel({ ...row, quarantined: 3 })).toBe("In quarantine");
});

it("keeps a physical count when supply data is absent and labels a safety minimum separately", () => {
  const counts = [{ plant: "Shop", available: 1 }];
  expect(shelfAvailability(counts, []).free).toBe(1);
  const availability = shelfAvailability(counts, [{ ...shop, open_demand_qty: "0", customer_orders: [] }]);
  expect(stockLabel({ availability, onHand: 1, quarantined: 0, status: "out_of_stock" })).toBe("Safety stock");
});
