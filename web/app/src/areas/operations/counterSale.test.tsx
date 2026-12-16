import { saleTotals, returnAmounts } from "../books/receiptAmounts";
import { cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { bomcadApi, BomcadApiError } from "../../api/client";
import { renderLive } from "../../test/liveView";
import { CounterSaleDrawer, counterShelves, type CounterItem } from "./CounterSale";
import type { StockPositionRow } from "./InventoryRemnantsView";

afterEach(() => {
  cleanup();
  sessionStorage.clear();
  vi.restoreAllMocks();
});

const location: StockPositionRow = {
  id: "FRONT", partId: "FF-R", plant: "Main", storageLocation: "Lights", lotId: "A",
  onHand: "4", reserved: "1", available: "3", unit: "ea", bucket: "Unrestricted",
  unitCost: "11.25", totalValue: "45.00",
};
const item: CounterItem = {
  partId: "FF-R", name: "Firefly USB rear light", unit: "ea", price: "24.00",
  shelves: counterShelves([location], [{ plant_id: "Main", transferable_qty: "2" }]),
};
const enter = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
function open(stock = item, order = vi.fn()) {
  return renderLive("cycles", "smb_general", <CounterSaleDrawer item={stock} company="US01" currency="USD"
    onOrder={order} onSaved={vi.fn()} onClose={vi.fn()} />);
}

it("rounds the subtotal and then the tax to even in the company's currency", () => {
  expect(saleTotals("1", "0.10", "5", "USD")).toEqual({ subtotal: "0.10", tax: "0.00", paid: "0.10" });
  expect(saleTotals("1", "0.30", "5", "USD")?.paid).toBe("0.32");
  expect(saleTotals("0.5", "2.05", "10", "USD")).toEqual({ subtotal: "1.02", tax: "0.10", paid: "1.12" });
  expect(saleTotals("1", "150", "5", "JPY")?.paid).toBe("158");
  expect(saleTotals("1", "24", "", "USD")).toBeUndefined();
  expect(saleTotals("1", "24", "100.0001", "USD")).toBeUndefined();
  expect(saleTotals("1", "24.001", "0", "USD")).toBeUndefined();
});

it("keeps sales orders available and limits the sale to the selected lot and uncommitted stock", () => {
  const shelves = counterShelves([location, { ...location, lotId: "B", available: "1" },
    { ...location, lotId: "C", bucket: "Quarantine" }], [{ plant_id: "Main", transferable_qty: "2" }]);
  const order = vi.fn();
  open({ ...item, shelves }, order);
  expect(screen.queryByText(/Lot C/)).toBeNull();
  const submit = screen.getByRole("button", { name: "Record cash sale" });
  enter("Sales tax (%)", "0");
  expect(submit).toBeDisabled();
  enter("Sell from", "0");
  enter("Quantity (ea)", "3");
  expect(screen.getByRole("alert")).toHaveTextContent("2 ea available");
  expect(submit).toBeDisabled();
  enter("Quantity (ea)", "1.5");
  expect(screen.getByRole("alert")).toHaveTextContent("whole quantity");
  expect(submit).toBeDisabled();
  enter("Quantity (ea)", "2");
  expect(submit).toBeEnabled();
  enter("Sell from", "1");
  expect(screen.getByText("1 ea available for sale")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Create sales order" }));
  expect(order).toHaveBeenCalledWith("Main");
});

it("checks an interrupted payment with the same receipt after reopening an empty shelf", async () => {
  const post = vi.spyOn(bomcadApi, "booksOp").mockRejectedValueOnce(new TypeError("Offline"))
    .mockResolvedValueOnce({
      invoice_id: "RCPT-1", date: "2026-12-15", subtotal: "48", tax_amount: "3.96", amount_paid: "51.96",
      lines: [{ description: item.name, quantity: "2", unit_price: "24" }],
      counter_sale: { part_id: item.partId, storage_location: "Lights", payment: "card" },
    });
  const { unmount } = open();
  enter("Quantity (ea)", "2");
  enter("Payment received", "card");
  const submit = screen.getByRole("button", { name: "Record card payment" });
  expect(submit).toBeDisabled();
  enter("Sales tax (%)", "8.25");
  fireEvent.click(submit);
  fireEvent.click(submit);
  expect(await screen.findByRole("alert")).toHaveTextContent("No confirmation");
  expect(post).toHaveBeenCalledTimes(1);
  expect(post).toHaveBeenCalledWith("cycles", "books.counter.sale", expect.objectContaining({
    receipt_id: expect.stringMatching(/^RCPT-[A-F0-9]+$/), plant: "Main", storage_location: "Lights", lot_id: "A",
    quantity: "2", unit_price: "24.00", tax_rate: "8.25", amount_paid: "51.96", payment: "card", confirmed: true,
  }));
  unmount();
  open({ ...item, shelves: [] });
  fireEvent.click(screen.getByRole("button", { name: "Retry $51.96 card sale" }));
  expect(await screen.findByRole("dialog", { name: "Paid receipt" })).toHaveTextContent("Paid by card$51.96");
  expect(post.mock.calls[0]).toEqual(post.mock.calls[1]);
});

it("keeps the form editable after the server rejects a stock change", async () => {
  const post = vi.spyOn(bomcadApi, "booksOp").mockRejectedValue(new BomcadApiError(400, "validation", "Only 1 available."));
  open();
  enter("Quantity (ea)", "2");
  enter("Sales tax (%)", "0");
  fireEvent.click(screen.getByRole("button", { name: "Record cash sale" }));
  await waitFor(() => expect(post).toHaveBeenCalledTimes(1));
  expect(await screen.findByRole("alert")).toHaveTextContent("Only 1 available.");
  enter("Quantity (ea)", "1");
  expect(screen.getByText("Total $24.00")).toBeVisible();
});

it("keeps every cent of tax across partial gift returns", () => {
  expect(returnAmounts("3", [], "1", "0.16", "0.01", "USD")?.credit).toBe("0.05");
  expect(returnAmounts("3", ["1"], "1", "0.16", "0.01", "USD")?.credit).toBe("0.06");
  expect(returnAmounts("3", ["1", "1"], "1", "0.16", "0.01", "USD")?.credit).toBe("0.05");
  expect(returnAmounts("3", ["1", "1"], "2", "0.16", "0.01", "USD")).toBeUndefined();
  expect(returnAmounts("0.75", ["0.5"], "0.25", "1200", "120", "JPY")?.credit).toBe("400");
});
