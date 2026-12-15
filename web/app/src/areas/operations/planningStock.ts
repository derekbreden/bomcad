import type { StatusTone } from "../../types/domain";

const quantity = new Intl.NumberFormat("en-US", { maximumFractionDigits: 6 });
export const stockQty = (value: number) => quantity.format(value);

export function stockGap(needed: number, safety: number) {
  const reserve = Math.min(needed, Math.max(safety, 0));
  const shortage = Number((needed - reserve).toFixed(6));
  const balance = safety - needed;
  return {
    label: shortage > 0 ? `Short ${stockQty(shortage)}` : `${stockQty(needed)} below safety stock`,
    detail: shortage > 0 && reserve > 0
      ? `${stockQty(shortage)} for demand + ${stockQty(reserve)} for safety stock`
      : shortage > 0
        ? `${stockQty(shortage)} for demand`
        : `${stockQty(balance)} left against a safety stock target of ${stockQty(safety)}`,
    shortage,
    reserve,
  };
}

export function receiptUse(qty: number, balance: number, safety = 0) {
  const needed = Number((safety - balance + qty).toFixed(6));
  if (balance < safety || needed <= 0) return undefined;
  const { shortage, reserve } = stockGap(needed, safety);
  return [
    shortage > 0 && `${stockQty(shortage)} for demand`,
    reserve > 0 && `${stockQty(reserve)} for safety stock`,
    balance > safety && `${stockQty(balance - safety)} above target`,
  ].filter(Boolean).join(" + ");
}

export function balanceStatus(row: {
  projectedAvail: number;
  safetyStock?: number;
  exception: string | null;
  mrpElement: string;
}): { label: string; tone: StatusTone } {
  const safety = row.safetyStock ?? 0;
  if (row.projectedAvail < safety) {
    const gap = stockGap(safety - row.projectedAvail, safety);
    return { label: gap.label, tone: gap.shortage > 0 ? "red" : "orange" };
  }
  if (row.mrpElement === "PlannedOrder") return { label: "With planned supply", tone: "blue" };
  if (row.exception) return { label: row.exception, tone: "orange" };
  return { label: "Covered", tone: "green" };
}
