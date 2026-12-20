import { currencyMinorUnits } from "../../lib/format";

export function moneyString(value: bigint, digits: number): string {
  if (value < 0n) return "-" + moneyString(-value, digits);
  const text = value.toString().padStart(digits + 1, "0");
  return digits ? text.slice(0, -digits) + "." + text.slice(-digits) : text;
}

// Match Books: round each line and its tax to the nearest minor unit, with ties to even.
function rounded(value: bigint, divisor: bigint) {
  const units = value / divisor;
  const twiceRemainder = (value % divisor) * 2n;
  return twiceRemainder > divisor || (twiceRemainder === divisor && units % 2n !== 0n) ? units + 1n : units;
}

export function decimal(value: string, places: number) {
  if (!/^\d{1,12}(\.\d+)?$/.test(value)) return null;
  const [whole, fraction = ""] = value.split(".");
  if (/[1-9]/.test(fraction.slice(places))) return null;
  return BigInt(whole + fraction.slice(0, places).padEnd(places, "0"));
}

export function inventoryValue(quantity: bigint, unitCost: bigint, digits: number) {
  return rounded(quantity * unitCost, 10n ** BigInt(12 - digits));
}

export function lineMinorUnits(quantity: string, price: string, digits: number) {
  const units = decimal(quantity, 6);
  const minor = decimal(price, digits);
  return units && minor !== null ? rounded(units * minor, 1000000n) : null;
}

export function saleTotals(quantity: string, price: string, rate: string, currency: string) {
  const digits = currencyMinorUnits(currency);
  const subtotal = lineMinorUnits(quantity, price, digits);
  const percent = decimal(rate, 4);
  if (!subtotal || percent === null || percent > 1000000n) return;
  const tax = rounded(subtotal * percent, 1000000n);
  if (subtotal + tax > Number.MAX_SAFE_INTEGER) return;
  return { subtotal: moneyString(subtotal, digits), tax: moneyString(tax, digits), paid: moneyString(subtotal + tax, digits) };
}

export function basketTotals(
  lines: { quantity: string; unit_price: string; taxable?: boolean; line_tax_rate?: string }[],
  rate: string,
  currency: string,
) {
  if (!lines.length) return;
  const digits = currencyMinorUnits(currency);
  let subtotal = 0n;
  let tax = 0n;
  const items = [];
  for (const line of lines) {
    const lineRate = line.taxable === false ? "0" : (line.line_tax_rate ?? rate);
    const amounts = saleTotals(line.quantity, line.unit_price, lineRate, currency);
    if (!amounts) return;
    const price = decimal(amounts.subtotal, digits);
    const included = decimal(amounts.tax, digits);
    if (price === null || included === null) return;
    subtotal += price;
    tax += included;
    items.push(amounts);
  }
  if (subtotal + tax > Number.MAX_SAFE_INTEGER) return;
  return { subtotal: moneyString(subtotal, digits), tax: moneyString(tax, digits),
    paid: moneyString(subtotal + tax, digits), items };
}

export function splitTenderAmounts(due: string, cashPart: string, currency: string) {
  const digits = currencyMinorUnits(currency);
  const total = decimal(due, digits);
  const cash = decimal(cashPart.trim(), digits);
  if (total === null || cash === null || cash <= 0n || cash >= total) return null;
  return {
    cashAmount: moneyString(cash, digits),
    cardAmount: moneyString(total - cash, digits),
  };
}

export function cashChange(paid: string, tendered: string, currency: string) {
  const digits = currencyMinorUnits(currency);
  const received = decimal(tendered.trim(), digits);
  const total = decimal(paid, digits);
  if (total === null || received === null || received < total) return null;
  return { received: moneyString(received, digits), change: moneyString(received - total, digits) };
}

export function creditAmounts(total: string, available: string, currency: string) {
  const digits = currencyMinorUnits(currency);
  const price = decimal(total, digits);
  const credit = decimal(available, digits);
  if (!price || !credit) return;
  const used = credit < price ? credit : price;
  return {
    amount: moneyString(used, digits),
    balance: moneyString(price - used, digits),
    remaining: moneyString(credit - used, digits),
    covered: used === price,
  };
}

export function creditNumber() {
  const number = crypto.getRandomValues(new Uint32Array(1))[0].toString(16).toUpperCase().padStart(8, "0");
  return "CM-" + number;
}

export function returnAmounts(
  sold: string, previous: string[], quantity: string, paid: string, originalTax: string, currency: string,
) {
  const digits = currencyMinorUnits(currency);
  const units = decimal(sold, 6);
  const prior = previous.reduce((sum, item) => sum + (decimal(item, 6) ?? 0n), 0n);
  const count = decimal(quantity, 6);
  const total = decimal(paid, digits);
  const tax = decimal(originalTax, digits);
  if (!units || !count || count + prior > units || total === null || tax === null || tax > total) return;
  const share = (n: bigint) => rounded(n * (prior + count), units) - rounded(n * prior, units);
  const subtotal = share(total - tax);
  const included = share(tax);
  return {
    subtotal: moneyString(subtotal, digits),
    tax: moneyString(included, digits),
    credit: moneyString(subtotal + included, digits),
  };
}
