import { currencyMinorUnits } from "../../lib/format";
import type { StockMovementDto, WorkOrderRecord } from "../../types/domain";
import type { QuoteStudy } from "../engineering/quoteStudy";

type Basis = NonNullable<QuoteStudy["materialBasis"]>[number];
type Job = Pick<WorkOrderRecord, "id" | "item_id" | "plant_id" | "qty_completed" | "actual_material_cost">;

export function traceMaterials(
  study: Pick<QuoteStudy, "materialBasis" | "materialCost">, currency: string, actual: number,
  root: string, plant: string, movements: StockMovementDto[], jobs: Job[] = [],
) {
  const scale = 10 ** currencyMinorUnits(currency);
  const minor = (value: number) => Math.round(value * scale);
  const value = (m: StockMovementDto) => Math.abs(Number(m.total_value));
  const quantity = (m: StockMovementDto) => -Number(m.qty);
  const amount = (lines: StockMovementDto[]) => lines.reduce((sum, m) => sum + value(m), 0);
  const basis = study.materialBasis ?? [];
  const quoted = basis.filter(line => line.quotedQty > 0);
  const rate = (part: Basis) => part.unitCost ?? NaN;
  const estimate = quoted.reduce((sum, part) => sum + part.quotedQty * rate(part), 0);
  const issued = movements.filter(m => !m.reversed && m.plant === plant && m.sap_code === "261" && quantity(m) > 0);
  const usedJobs = new Set([root]);
  function expand(id: string): StockMovementDto[] {
    const lines = issued.filter(m => m.order_id === id);
    return lines.flatMap(line => {
      const matches = jobs.filter(job => job.item_id === line.part_id && job.plant_id === plant &&
        job.id === line.lot_id && !usedJobs.has(job.id) && Number(job.qty_completed) === quantity(line) &&
        minor(Number(job.actual_material_cost)) === minor(value(line)));
      if (matches.length !== 1) return [line];
      const child = matches[0].id;
      usedJobs.add(child);
      const inputs = expand(child);
      return inputs.length && inputs.every(m => m.currency === line.currency) &&
        minor(amount(inputs)) === minor(value(line)) ? inputs : [line];
    });
  }
  const issues = expand(root);
  const rows = issues.map(m => {
    const part = basis.find(p => p.id === m.part_id && p.unit === m.unit);
    return { movement: m, name: part?.name || m.part_id, qty: quantity(m), cost: value(m),
      standard: part ? quantity(m) * rate(part) : NaN };
  });
  const standard = rows.reduce((sum, r) => sum + r.standard, 0);
  const complete = issues.length > 0 && issues.every(m => m.currency === currency) &&
    Number.isFinite(actual) && minor(amount(issues)) === minor(actual);
  const comparable = complete && Number.isFinite(standard) && quoted.length > 0 &&
    study.materialCost != null && minor(estimate) === minor(study.materialCost);
  const difference = comparable ? {
    mix: (minor(standard) - minor(estimate)) / scale,
    prices: (minor(actual) - minor(standard)) / scale,
  } : undefined;
  return { quoted, rows, complete, difference };
}
