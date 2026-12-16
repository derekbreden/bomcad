import { formatEnumLabel } from "../../lib/enumLabels";
import type { StockPositionRow } from "./InventoryRemnantsView";

export function formatItemCategoryLabel(kind?: string): string {
  switch ((kind ?? "").toLowerCase()) {
    case "manufactured":
      return "Manufactured";
    case "purchased":
      return "Purchased";
    case "raw_bar_stock":
      return "Bar Stock";
    case "service":
      return "Service";
    case "non_inventory":
      return "Non-Stock";
    case "phantom":
      return "Subassembly";
    default:
      return kind ? formatEnumLabel(kind) : "Part";
  }
}

export interface SearchablePart {
  partId: string;
  sku: string;
  name: string;
  category: string;
  unit: string;
  positions: StockPositionRow[];
  availability?: { orders: { order_id: string; customer: string }[] };
}

function key(text: string) {
  return text.normalize("NFKC").toLowerCase().replace(/×/g, "x").replace(/⁄/g, "/").replace(/\s+/g, "");
}

export function shelfMatch(text: string) {
  const terms = text.trim().split(/\s+/).filter(Boolean).map(key);
  return (part: SearchablePart) => {
    if (!terms.length) return true;
    const fields = [
      part.partId, part.sku, part.name, part.category, part.unit,
      ...part.positions.flatMap(p => [p.storageLocation, p.lotId, p.serialNo, p.plant]),
      ...(part.availability?.orders.flatMap(o => [o.order_id, o.customer]) ?? []),
    ].map(field => key(field ?? ""));
    return terms.every(term => fields.some(field => field.includes(term)));
  };
}
