import { useMemo } from "react";
import { useQuery } from "@tanstack/react-query";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";
import { nonStock } from "./SalesQuoteModel";
import { formatQty, shelfBalance, shelfLocations } from "./shelfAvailability";
import { extractLiveStock, shelfQueries } from "./shelfData";
import { formatItemCategoryLabel, shelfMatch, type SearchablePart } from "./shelfSearch";

export function useStockLookup(tenant: string, company: string, viewer: string | undefined, enabled: boolean, text: string) {
  const queries = shelfQueries(tenant, company, viewer);
  const options = { enabled, retry: false, gcTime: 0 };
  const items = useQuery({ ...queries.items, ...options });
  const ledger = useQuery({ ...queries.ledger, ...options });
  const supply = useQuery({ ...queries.supply, ...options });

  const parts = useMemo(() => {
    const rows = new Map<string, SearchablePart & { catalogOnly?: boolean; trackedOnly?: boolean }>();
    for (const { id, archived, data } of items.data?.items ?? []) {
      if (archived) continue;
      rows.set(id, {
        partId: id, sku: data.sku || id, name: data.name || data.sku || id, unit: data.base_unit || "ea",
        category: formatItemCategoryLabel(data.kind), catalogOnly: nonStock(data.kind), positions: [],
      });
    }
    for (const pos of extractLiveStock(ledger.data) ?? []) {
      const row = rows.get(pos.partId);
      if (row) row.positions.push(pos);
      else rows.set(pos.partId, {
        partId: pos.partId, sku: pos.partId, name: pos.partId, unit: pos.unit,
        category: "Tracked Stock", trackedOnly: true, positions: [pos],
      });
    }
    return [...rows.values()];
  }, [items.data, ledger.data]);

  const byPlant = useMemo(() => {
    const balances = new Map<string, MultiPlantPartDto["by_plant"]>();
    if (Array.isArray(supply.data?.parts)) {
      for (const part of supply.data.parts as MultiPlantPartDto[]) balances.set(part.part_id, part.by_plant);
    }
    return balances;
  }, [supply.data]);

  const ready = ledger.isSuccess && supply.isSuccess && !ledger.isFetching && !supply.isFetching
    && Array.isArray(ledger.data.positions) && Array.isArray(supply.data.parts);
  const results = useMemo(() => {
    if (!enabled || !text || !items.data) return [];
    const command = text.match(/^((?:material\s+)?master|catalog(?:ue)?|mm0[23]|item|part|sku|inventory|stock)\s+/);
    const catalog = command && /master|catalog|mm0/.test(command[1]);
    const term = text.slice(command?.[0].length ?? 0);
    const matches = shelfMatch(term);
    return parts.flatMap(row => {
      if ((catalog && row.trackedOnly) || !matches(row)) return [];
      const { partId: id, sku, name, unit, positions } = row;
      const edit = catalog || row.catalogOnly;
      const exact = id.toLowerCase() === term || sku.toLowerCase() === term;
      const details = edit ? [row.category, unit] : !ready ? ["Check availability"] : [
        formatQty(shelfBalance(positions, byPlant.get(id) ?? []).available) + " " + unit + " available",
        ...shelfLocations(positions),
      ];
      if (sku !== name) details.push(sku);
      return [{ id, label: name, detail: details.join(" · "), edit, exact }];
    });
  }, [enabled, text, items.data, ready, parts, byPlant]);

  return { results, sources: [items, ledger, supply] };
}
