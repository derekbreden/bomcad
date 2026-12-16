import { cents as toCents, machineCost, type MachineEstimate, type MachineTime } from "./machineTime";
import type { StudyEvidence } from "../issues/engineeringReview";
import type { materialBasis } from "./buildPlan";

/** Prices are per unit. Material costs cover the entire batch, including any fixed quantities. */
export interface QuoteStudy {
  tenant: string;
  company: string;
  bomId: string;
  plant?: string;
  effectiveDate: string;
  components: { part_id: string; qty_required: string; qty_fixed?: string; unit: string }[];
  partId: string;
  partName: string;
  unit: string;
  fromRevision: string;
  toRevision: string;
  quantity: number;
  change: string;
  description: string;
  currentMaterialCost: number | null;
  materialCost: number | null;
  materialBasis?: ReturnType<typeof materialBasis>;
  targetMargin: number | null;
  unitPrice: string;
  /** Draft allowance, saved in Sales as additional_batch_cost. */
  additionalBatchCost?: string;
  machineTime?: MachineEstimate;
  ticketId?: string;
  evidence?: StudyEvidence;
}

export const quoteStudyKey = (tenant: string, company: string) => ["quote-study", tenant, company] as const;

export type PriceChoice = { by: "unit" | "margin"; value: string };

export function batchSize(text: string) {
  const size = /^\d+$/.test(text) ? Number(text) : 0;
  return size >= 1 && size <= 100000 ? size : undefined;
}

/** Prices have two decimals. A margin target is a minimum, even for an uneven batch. */
export function priceStudy(cost: number | null, quantity: number, catalog?: string, choice?: PriceChoice) {
  const list = Number(catalog);
  const listPrice = list > 0 && Number.isFinite(list) ? list.toFixed(2) : "";
  const target = choice?.by === "margin" ? toCents(choice.value) : NaN;
  const targetMargin = target >= 0 && target < 10_000 ? target / 100 : null;
  const priced = cost !== null && Number.isFinite(cost) && cost >= 0;
  const useTarget = choice?.by === "margin";
  const rawCents = useTarget
    ? targetMargin !== null && priced ? cost * 1_000_000 / (quantity * (10_000 - target)) : NaN
    : toCents(choice?.value ?? listPrice);
  const cents = Math.ceil(rawCents - 4 * Number.EPSILON * rawCents);
  const valid = cents > 0 && Number.isSafeInteger(quantity) && quantity > 0 && Number.isSafeInteger(cents * quantity);
  const unitPrice = valid ? (cents / 100).toFixed(2) : "";
  const total = valid ? cents * quantity / 100 : null;
  const remainder = total !== null && priced ? total - cost : null;
  return {
    listPrice, unitPrice, targetMargin, total, remainder,
    margin: remainder !== null && total ? 100 * remainder / total : null,
    priceInput: choice?.by === "unit" ? choice.value : unitPrice,
    marginInput: useTarget ? choice.value : "",
  };
}

export function batchPrice(materials: number | null, quantity: number, allowance: string, catalog?: string,
  choice?: PriceChoice, machineTime?: MachineTime) {
  const cents = allowance ? toCents(allowance) : 0;
  const machine = machineTime && machineCost(quantity, allowance, machineTime);
  const extra = machineTime ? machine?.total ?? null : Number.isSafeInteger(cents) ? cents / 100 : null;
  const cost = materials !== null && extra !== null ? materials + extra : null;
  return { ...priceStudy(cost, quantity, catalog, choice), extra, cost, machine };
}
