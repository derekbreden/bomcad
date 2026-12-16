import { expect, it } from "vitest";
import { afterReturns, counterDays, counterDocuments, countCash } from "./counterDays";

const sale = { company: "US01", plant: "East", currency: "USD", payment: "cash" } as const;
const light = {
  id: "RC-1", issueDate: "2026-12-15", total: "25.80", paid: "25.80", taxAmount: "1.800",
  counterSale: sale,
};

it("keeps receipts and their credits together without unrelated customer invoices or memos", () => {
  const returned = { ...light, counterSale: { ...sale, returns: [{ credit_id: "CM-1", date: light.issueDate, quantity: "1" }] } };
  const memo = { ...light, id: "CM-1", total: "-25.80", counterSale: undefined };
  const records = [memo, { ...memo, id: "CM-2" }, returned, { ...memo, id: "INV", total: "18.00" }];
  expect(counterDocuments(records)).toEqual([memo, returned]);
});

it("balances only walk-in cash at that location and shows card receipts and included tax separately", () => {
  const [day] = counterDays([
    light,
    { ...light, id: "RC-2", counterSale: { ...sale, payment: "card" } },
    { ...light, id: "INV", counterSale: undefined },
  ]);
  expect(day).toMatchObject({ cash: 2580n, card: 2580n, tax: 360n, credit: 0n, unresolved: [] });
  expect(countCash(day, "100", "20", "105.70")).toMatchObject({ expected: 10580n, variance: -10n });
  expect(countCash(day, "0", "", "25.80").variance).toBe(0n);
  expect(countCash(day, "0", "", "25.81").variance).toBe(1n);
  expect(countCash(day, "", "", "0").variance).toBeNull();
  expect(countCash(day, "10", "36", "0").variance).toBeNull();
  expect(countCash(day, "10", "", "35.801").variance).toBeNull();
});

it("keeps store credit on the return date, even after it has been spent", () => {
  const memo = { id: "CM-1", issueDate: "2026-12-17", total: "-25.80", balanceDue: "0" };
  const returned = { ...light, counterSale: {
    ...sale, returns: [{ date: memo.issueDate, quantity: "1", credit_id: memo.id }],
  } };
  const [later, earlier] = counterDays([returned, memo]);
  expect(earlier).toMatchObject({ cash: 2580n, credit: 0n });
  expect(later).toMatchObject({ cash: 0n, credit: 2580n, entries: [{ id: memo.id, source: light.id }] });
  expect(countCash(later, "35", "", "35").variance).toBe(0n);
  const [incomplete] = counterDays([returned]);
  expect(incomplete.unresolved).toEqual([memo.id]);
  expect(countCash(incomplete, "35", "", "35").variance).toBeNull();
});

it("separates companies, locations and currencies down to each currency’s minor unit", () => {
  const days = counterDays([
    light,
    { ...light, id: "RC-2", counterSale: { ...sale, company: "US02" } },
    { ...light, id: "RC-3", counterSale: { ...sale, plant: "West" } },
    { ...light, id: "RC-4", counterSale: { ...sale, currency: "KWD" }, total: "1.005", paid: "1.005", taxAmount: "0.005" },
    { ...light, id: "RC-5", counterSale: { ...sale, currency: "JPY" }, total: "501", paid: "501", taxAmount: "1" },
  ]);
  expect(days).toHaveLength(5);
  expect(days.find(row => row.currency === "KWD")?.cash).toBe(1005n);
  expect(days.find(row => row.currency === "JPY")?.cash).toBe(501n);
});

it("counts the cash and card portions of split sales once and keeps used credit out of the drawer", () => {
  const credit = { credit_id: "CM-1", customer_id: "P", customer_name: "Pat", available: "25.98", amount: "12.45" };
  const [day] = counterDays([
    { ...light, total: "12.45", credited: "12.45", paid: "0", taxAmount: "0.95", counterSale: { ...sale, payment: "credit", credit } },
    { ...light, id: "RC-2", total: "15", credited: "13.53", paid: "1.47",
      counterSale: { ...sale, credit: { ...credit, available: "13.53", amount: "13.53" } } },
    { ...light, id: "RC-3", credited: "25", paid: "0.80",
      counterSale: { ...sale, payment: "card", credit: { ...credit, credit_id: "CM-2", available: "25", amount: "25" } } },
  ]);
  expect(day).toMatchObject({ creditUsed: 5098n, cash: 147n, card: 80n, tax: 455n, unresolved: [] });
  expect(day.entries).toHaveLength(3);
  expect(countCash(day, "25", "0", "26.47").variance).toBe(0n);
});

it("keeps an unmatched credit or missing tender out of a finished count", () => {
  const [day] = counterDays([{ ...light, paid: "0", credited: "25.80", counterSale: { ...sale, payment: "credit" } }]);
  expect(day.unresolved).toEqual(["RC-1"]);
  expect(countCash(day, "10", "0", "10").variance).toBeNull();
});

it("keeps tendered bills separate from the cash sale and flags impossible change", () => {
  const [day] = counterDays([
    { ...light, counterSale: { ...sale, cash_tendered: "40.00" } },
    { ...light, id: "SHORT", counterSale: { ...sale, cash_tendered: "25.79" } },
    { ...light, id: "CARD", counterSale: { ...sale, payment: "card", cash_tendered: "50" } },
    { ...light, id: "INVALID", counterSale: { ...sale, cash_tendered: "40.555" } },
  ]);
  expect(day.cash).toBe(2580n);
  expect(day.entries).toMatchObject([{ id: "RC-1", tendered: 4000n }]);
  expect(day.unresolved).toEqual(["SHORT", "CARD", "INVALID"]);
  expect(countCash(day, "10", "", "35.80").variance).toBeNull();
});

it("shows sales and tax after a gift return even when the credit is spent on the same day", () => {
  const memo = { id: "CM-1", issueDate: light.issueDate, total: "-32.25", taxAmount: "-2.25" };
  const credit = { credit_id: memo.id, customer_id: "T", customer_name: "Tess", available: "32.25", amount: "21.50" };
  const [day] = counterDays([
    { ...light, total: "32.25", taxAmount: "2.25", paid: "32.25", counterSale: { ...sale, payment: "card",
      returns: [{ credit_id: memo.id, date: memo.issueDate, quantity: "1" }] } },
    memo,
    { ...light, id: "RC-2", total: "21.50", taxAmount: "1.50", paid: "0", credited: "21.50",
      counterSale: { ...sale, payment: "credit", credit } },
  ]);
  expect(afterReturns(day)).toEqual({ gross: 5375n, total: 2150n, tax: 150n, beforeTax: 2000n });
  expect(day.card).toBe(3225n);
});
