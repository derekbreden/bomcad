import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../../api/client";
import { parseDecimal } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import type { ItemRecord } from "../../../types/domain";

/** A stocked shelf of one item, as the stock ledger reports it. */
export interface ReturnShelf {
  part_id: string;
  plant: string;
  storage_location: string;
  bucket: string | { kind: string };
  unit_cost: string;
}

export function shelfLabel(shelf: ReturnShelf) {
  return [shelf.plant, shelf.storage_location].join(" · ");
}

/** The company's stock and catalog, read while someone is putting returned goods back. */
export function useReturnStock(enabled: boolean) {
  const { activeTenant, activeTenantObj, liveAuthenticated } = useAppState();
  const stock = useQuery({
    queryKey: ["ledger-stock", activeTenant],
    queryFn: () => bomcadApi.getStockLedger(activeTenant, { company: activeTenantObj?.companies?.[0] }),
    enabled: liveAuthenticated && enabled,
    retry: false,
  });
  const catalog = useQuery({
    queryKey: ["master", activeTenant, "items"],
    queryFn: () => bomcadApi.listMaster<ItemRecord>(activeTenant, "items", { include_archived: false }),
    enabled: liveAuthenticated && enabled,
    retry: false,
  });
  return {
    items: catalog.data?.items ?? [],
    positions: Array.isArray(stock.data?.positions) ? stock.data.positions as ReturnShelf[] : [],
  };
}

/**
 * Where a returned item goes back in stock and what one of it cost: the one shelf it sits on,
 * or the one chosen when it sits on several, at that shelf's cost or else the catalog cost.
 */
export function returnShelf(stock: ReturnType<typeof useReturnStock>, part: string, location: string) {
  const shelves = stock.positions.filter(p => p.part_id === part.trim()
    && (typeof p.bucket === "string" ? p.bucket : p.bucket.kind).toLowerCase() === "unrestricted");
  const locations = [...new Set(shelves.map(shelfLabel))];
  const shelf = locations.length === 1 ? shelves[0] : shelves.find(p => shelfLabel(p) === location);
  const stockCost = new Set(shelves.filter(p => shelf && shelfLabel(p) === shelfLabel(shelf))
    .map(p => parseDecimal(p.unit_cost)).filter(n => n > 0));
  const item = stock.items.find(i => i.id === part.trim());
  const fromStock = stockCost.size === 1;
  const knownCost = fromStock ? [...stockCost][0] : parseDecimal(item?.data.standard_unit_cost_6dp);
  return {
    item,
    locations,
    shelf,
    knownCost,
    costSource: knownCost > 0 ? fromStock ? "Stock cost · " + shelfLabel(shelf!) : "Catalog cost" : "",
    needShelf: locations.length > 1 && !shelf,
  };
}
