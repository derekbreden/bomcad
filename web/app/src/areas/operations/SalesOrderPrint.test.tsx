import { act, cleanup, render, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { SalesOrderPrint } from "./SalesOrderPrint";

afterEach(cleanup);

it("prints the filtered backlog, including both blocked customers and the order total", () => {
  const common = { status: "Blocked", date: "Dec 29, 2026", currency: "USD" };
  const orders = () => [
    { ...common, order: "SO-2026-0001", customer: "Badger Fluid Power Distribution LLC", amount: 2160 },
    { ...common, order: "SO-MH-8001", customer: "Northstar Heavy Equipment Inc.", amount: 17700 },
  ];
  render(<SalesOrderPrint company="Midwest Hydraulic Controls Corp." orders={orders} />);
  expect(document.querySelector("article")).toBeNull();
  act(() => { window.dispatchEvent(new Event("beforeprint")); });
  const print = within(document.querySelector("article")!);
  expect(print.getAllByText("Blocked")).toHaveLength(2);
  expect(print.getByText("Badger Fluid Power Distribution LLC")).toBeTruthy();
  expect(print.getByText("Northstar Heavy Equipment Inc.")).toBeTruthy();
  expect(print.getByText("$2,160.00")).toBeTruthy();
  expect(print.getByText("$17,700.00")).toBeTruthy();
  expect(print.getByText("$19,860.00")).toBeTruthy();
  act(() => { window.dispatchEvent(new Event("afterprint")); });
  expect(document.querySelector("article")).toBeNull();
});

it("keeps separate totals for different currencies", () => {
  const base = { status: "Blocked", date: "Dec 29", customer: "Sample" };
  render(<SalesOrderPrint company="Midwest" orders={() => [
    { ...base, order: "A", currency: "USD", amount: 100 },
    { ...base, order: "B", currency: "EUR", amount: 42 },
    { ...base, order: "C", currency: "USD", amount: 15 },
  ]} />);
  act(() => { window.dispatchEvent(new Event("beforeprint")); });
  const print = within(document.querySelector("article")!);
  expect(print.getByText("Total · USD").parentElement).toHaveTextContent("$115.00");
  expect(print.getByText("Total · EUR").parentElement).toHaveTextContent("€42.00");
  act(() => { window.dispatchEvent(new Event("afterprint")); });
});

it("does not gather customer rows while printing the operator’s shop copy", () => {
  const orders = vi.fn(() => []);
  render(<><dialog open className="shop-dialog" /><SalesOrderPrint company="Sunpulse" orders={orders}/></>);
  act(() => { window.dispatchEvent(new Event("beforeprint")); });
  expect(orders).not.toHaveBeenCalled();
  expect(document.querySelector(".sales-print")).toBeNull();
});
