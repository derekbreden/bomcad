import type { BomRecord, ItemRecord } from "../../types/domain";
import { buildMaterials, type BatchRequirements, type BuildPart } from "../operations/buildMaterials";
import type { MultiPlantPartDto } from "../operations/InventoryRemnantsView";
import { batchSize } from "./quoteStudy";

export interface BatchSources {
  items: ItemRecord[];
  boms: BomRecord[];
  stock?: MultiPlantPartDto[];
}

export function initialSizes(size: number) {
  const options = size < 4 ? [size, size * 2, size * 5] : [Math.floor(size / 4), Math.floor(size / 2), size];
  return options.map(String);
}

export type BatchOption = {
  quantity: number;
  materials: number | null;
  build: NonNullable<ReturnType<ReturnType<typeof buildMaterials>["reprice"]>>;
  missing: string[];
  parts?: Map<string, BuildPart>;
};

interface Comparison {
  options: (BatchOption | undefined)[];
  capacity?: number;
  usingReserve?: number;
  limit?: string[];
  problem?: string;
}

export function batchPlan(study: BatchRequirements, sources: BatchSources) {
  const { items, boms, stock } = sources;
  const plant = study.plant ?? "";
  const materials = buildMaterials(study, plant, items, boms, stock ?? []);

  function requirements(quantity: number) {
    const { parts } = materials.plan(quantity);
    const absent = parts.filter(({ item }) => {
      const local = materials.balances.get(item.id);
      return !local || [local.available, local.open_demand_qty, local.safety_stock].some(
        value => value == null || !String(value).trim() || !Number.isFinite(Number(value)),
      );
    });
    if (absent.length) throw Error("Stock unknown at " + plant + " for " + absent.map(p => p.item.id).join(", ") + ".");
    return new Map(parts.map(part => [part.item.id, part]));
  }

  function selected() {
    if (!plant || !stock || !materials.canResize) return;
    try {
      return requirements(study.quantity);
    } catch {
      return;
    }
  }

  function compare(entries: string[]): Comparison {
    const sizes = entries.map(batchSize);
    const empty = entries.map(() => undefined);
    if (!plant) return { options: empty, problem: "Choose a plant on this assembly before comparing batches." };
    if (!materials.canResize) return { options: empty, problem: "Check the effective revision, units and quantities on this bill of materials." };

    const options = sizes.map((quantity): BatchOption | undefined => {
      if (!quantity) return;
      const cost = materials.reprice(quantity)!;
      const missing = cost.materialBasis.filter(p => p.quotedQty > 0 && p.unitCost === null).map(p => p.id);
      return { quantity, materials: cost.materialCost, missing, build: cost };
    });
    const max = Math.max(...sizes.map(q => q ?? 0));
    if (!max) return { options };
    if (!stock) return { options, problem: "Stock unavailable. Check inventory before promising a date." };
    try {
      for (const option of options) {
        if (option) option.parts = requirements(option.quantity);
      }
      const capacity = materials.capacity(max, false);
      if (capacity === undefined || capacity === max) return { options, capacity };
      const limit = materials.plan(capacity + 1).parts.filter(p => p.replenish > 0).map(p => p.item.id);
      return { options, capacity, limit, usingReserve: materials.capacity(max, true) };
    } catch (err) {
      return { options, problem: err instanceof Error ? err.message : "Check stock and component quantities." };
    }
  }
  return { selected, compare };
}
