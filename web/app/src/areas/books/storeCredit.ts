import { formatMoney, formatShortDate } from "../../lib/format";
import type { CounterCredit } from "../../types/counter";
import { creditAmounts } from "./receiptAmounts";

export function creditReference(id: string, issued?: string) {
  return issued ? id + " · " + formatShortDate(issued, true) : id;
}

export function receiptCreditRows(credit: CounterCredit, currency: string) {
  const remaining = creditAmounts(credit.amount, credit.available, currency)?.remaining;
  return [
    { label: "Store credit used", value: formatMoney(credit.amount, currency) },
    ...(remaining ? [{ label: "Credit left at sale", value: formatMoney(remaining, currency) }] : []),
  ];
}
