import { parseDecimal } from "../../lib/format";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";

type Supply = MultiPlantPartDto["by_plant"];
type Balance = { plant: string; available: number };

export function shelfAvailability(counts: Balance[], supply: Supply) {
  const free = counts.reduce((sum, count) => {
    const stock = supply.find(p => p.plant_id === count.plant);
    const limit = stock ? parseDecimal(stock.transferable_qty) : count.available;
    return sum + Math.max(0, Math.min(limit, count.available));
  }, 0);
  const buffer = supply.reduce((sum, p) => sum + parseDecimal(p.safety_stock), 0);
  const needed = supply.reduce((sum, p) => sum + parseDecimal(p.open_demand_qty), 0);
  const orders = supply.flatMap(p => (p.customer_orders ?? []).map(order => ({ ...order, plant: p.plant_id })));
  const other = Math.max(0, needed - orders.reduce((sum, o) => sum + parseDecimal(o.quantity), 0));
  return { free, buffer, needed, other, orders, supply };
}

export function stockLabel(row: {
  onHand: number; quarantined: number;
  availability: ReturnType<typeof shelfAvailability>;
  status: "in_stock" | "low_stock" | "out_of_stock";
}) {
  if (row.status === "in_stock") return "In stock";
  if (row.status === "low_stock") return "Below reorder point";
  if (row.onHand <= 0) return "Out of stock";
  if (row.quarantined >= row.onHand) return "In quarantine";
  if (row.availability.needed > 0) return "Committed";
  if (row.availability.buffer > 0) return "Safety stock";
  return "Reserved";
}
