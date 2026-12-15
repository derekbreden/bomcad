import { act, cleanup, render, within } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { SalesOrderPrint } from "./SalesOrderPrint";

afterEach(cleanup);

it("prints the filtered backlog, including both blocked customers and each currency total", () => {
  const common = { status: "Blocked", date: "Dec 29, 2026", currency: "USD" };
  const orders = () => [
    { ...common, order: "SO-2026-0001", customer: "Badger Fluid Power Distribution LLC", amount: 2160 },
    { ...common, order: "SO-MH-0001", customer: "Northstar Heavy Equipment Inc.", amount: 17700 },
  ];
  render(<SalesOrderPrint company="Midwest Hydraulics" orders={orders} />);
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
