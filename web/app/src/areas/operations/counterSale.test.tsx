import { creditAmounts, saleTotals, returnAmounts } from "../books/receiptAmounts";
import { cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { bomcadApi, BomcadApiError } from "../../api/client";
import { renderLive } from "../../test/liveView";
import { CounterSaleDrawer, counterShelves, type CounterItem } from "./CounterSale";
import type { StockPositionRow } from "./InventoryRemnantsView";

afterEach(() => {
  cleanup();
  sessionStorage.clear();
  localStorage.clear();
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

it("keeps an explicit till rate across sales and holds, with one-off overrides and a clear action", () => {
  const first = open();
  const field = () => screen.getByLabelText("Sales tax (%)");
  expect(field()).toHaveValue("");
  enter("Sales tax (%)", "100.01");
  expect(screen.queryByRole("button", { name: "Save till rate" })).toBeNull();
  enter("Sales tax (%)", "7.5");
  fireEvent.click(screen.getByRole("button", { name: "Save till rate" }));
  expect(screen.getByRole("button", { name: "Clear saved 7.5%" })).toBeVisible();
  first.unmount();
  const second = open();
  expect(field()).toHaveValue("7.5");
  fireEvent.click(screen.getByRole("button", { name: "Hold for pickup" }));
  expect(field()).toHaveValue("7.5");
  enter("Sales tax (%)", "0");
  second.unmount();
  const elsewhere = open({ ...item, shelves: item.shelves.map(row => ({...row, plant: "West"})) });
  expect(field()).toHaveValue("");
  elsewhere.unmount();
  const third = open();
  expect(field()).toHaveValue("7.5");
  fireEvent.click(screen.getByRole("button", { name: "Clear saved 7.5%" }));
  expect(field()).toHaveValue("7.5");
  third.unmount();
  open();
  expect(field()).toHaveValue("");
});

it("keeps the sale available when this browser cannot save the rate", () => {
  open();
  enter("Sales tax (%)", "7.5");
  vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => { throw new Error("storage unavailable"); });
  fireEvent.click(screen.getByRole("button", { name: "Save till rate" }));
  expect(screen.getByRole("alert")).toHaveTextContent("Couldn’t save the rate");
  expect(screen.getByRole("button", { name: "Record cash sale" })).toBeEnabled();
});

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
  enter("Payment method", "card");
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

it("keeps the entire receipt for a retry even when reopened from the second item", async () => {
  const patch: CounterItem = { ...item, partId: "KIT", name: "Puncture kit", price: "6.50" };
  const post = vi.spyOn(bomcadApi, "booksOp").mockRejectedValueOnce(new TypeError("Offline"))
    .mockResolvedValueOnce({
      invoice_id: "RCPT-2", date: "2026-12-15", subtotal: "30.50", tax_amount: "0", amount_paid: "30.50",
      lines: [item, patch].map(i => ({ description: i.name, quantity: "1", unit_price: i.price })),
      counter_sale: { payment: "card", items: [item, patch].map(i => ({
        part_id: i.partId, storage_location: "Lights", subtotal: i.price,
      })) },
    });
  const { unmount } = renderLive("cycles", "smb_general",
    <CounterSaleDrawer item={item} company="US01" currency="USD" find={() => [patch]}
      onOrder={vi.fn()} onSaved={vi.fn()} onClose={vi.fn()} />);
  enter("Payment method", "card");
  enter("Sales tax (%)", "0");
  fireEvent.click(screen.getByRole("button", { name: "Add another item" }));
  fireEvent.click(screen.getByRole("button", { name: /Puncture kit/ }));
  expect(screen.queryByRole("button", { name: "Hold for pickup" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Create sales order" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Record card payment" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("No confirmation");
  expect(post.mock.calls[0][2]).toMatchObject({ amount_paid: "30.50", lines: [
    {part_id: item.partId, quantity: "1"}, {part_id: patch.partId, quantity: "1"},
  ] });
  unmount();
  open({ ...patch, shelves: [] });
  fireEvent.click(screen.getByRole("button", { name: "Retry $30.50 card sale" }));
  const paid = await screen.findByRole("dialog", { name: "Paid receipt" });
  expect(paid).toHaveTextContent(item.name);
  expect(paid).toHaveTextContent(patch.name);
  expect(post.mock.calls[1]).toEqual(post.mock.calls[0]);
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

const memo = {
  invoice_id: "CM-501", date: "2026-01-05", customer_name: "Nell West", customer_id: "NW-1",
  status: "credit_open", open_amount: "-25.98",
};
const destination = {
  credit_id: memo.invoice_id, customer_id: memo.customer_id, customer_name: memo.customer_name,
};
const paid = (payment: "cash" | "card" | "credit", cash_tendered?: string) => {
  const covered = payment === "credit";
  return {
    invoice_id: "RCPT-2", date: "2026-12-15", customer_name: memo.customer_name, customer_id: memo.customer_id,
    subtotal: covered ? "11.50" : "24.00", tax_amount: covered ? "0.95" : "1.98",
    grand_total: covered ? "12.45" : "25.98", amount_paid: covered ? "0" : "12.45",
    amount_credited: covered ? "12.45" : "13.53",
    lines: [{ description: item.name, quantity: "1", unit_price: covered ? "11.50" : "24.00" }],
    counter_sale: {
      part_id: item.partId, storage_location: "Lights", payment, cash_tendered,
      credit: { ...destination, amount: covered ? "12.45" : "13.53", available: covered ? "25.98" : "13.53" },
    },
  };
};

async function pickCredit() {
  enter("Payment method", "credit");
  fireEvent.click(await screen.findByRole("button", { name: /Nell West.*CM-501/ }));
}

it("spends the taxed price from the chosen customer's credit and keeps the remainder", async () => {
  const post = vi.spyOn(bomcadApi, "booksOp").mockResolvedValueOnce({ invoices: [
    memo,
    { ...memo, invoice_id: "CM-500", customer_id: "NW-2" },
    { ...memo, invoice_id: "CM-499", status: "refunded" },
    { ...memo, invoice_id: "CM-498", open_amount: "0.00" },
    { ...memo, invoice_id: "CM-497", customer_name: "Walk-in" },
    { ...memo, invoice_id: "CM-496", date: "2999-12-15" },
    { ...memo, invoice_id: "INV-1", open_amount: "24.00", status: "open" },
  ] }).mockResolvedValueOnce(paid("credit"));
  open({ ...item, price: "11.50" });
  enter("Sales tax (%)", "8.25");
  expect(post).not.toHaveBeenCalled();
  enter("Payment method", "credit");
  const search = await screen.findByLabelText("Find store credit");
  expect(post).toHaveBeenCalledWith("cycles", "books.invoices.list", {
    company: "US01", as_of: expect.stringMatching(/^\d{4}-\d\d-\d\d$/),
  });
  expect(screen.getAllByRole("button", { name: /CM-/ })).toHaveLength(2);
  expect(screen.getByRole("button", { name: /CM-501/ })).toHaveTextContent("CM-501 · Jan 5, 2026");
  expect(screen.getByRole("dialog")).not.toHaveTextContent(/NW-[12]/);
  fireEvent.change(search, { target: { value: "west nell" } });
  expect(screen.getAllByRole("button", { name: /Nell West/ })).toHaveLength(2);
  enter("Find store credit", "cm-501");
  expect(screen.queryByText(/CM-500/)).toBeNull();
  const submit = screen.getByRole("button", { name: "Apply store credit" });
  expect(submit).toBeDisabled();
  fireEvent.click(screen.getByRole("button", { name: /Nell West.*CM-501/ }));
  expect(screen.queryByLabelText("Pay balance by")).toBeNull();
  expect(screen.queryByLabelText("Cash received")).toBeNull();
  const form = screen.getByRole("dialog");
  expect(form).toHaveTextContent("Sales tax $0.95");
  expect(form).toHaveTextContent("CM-501 · Jan 5, 2026");
  expect(form).toHaveTextContent("Credit available$25.98");
  expect(form).toHaveTextContent("Credit to use$12.45");
  expect(form).toHaveTextContent("Credit after sale$13.53");
  expect(form).not.toHaveTextContent(/NW-1|Store credit used|Credit left/);
  fireEvent.click(submit);
  const receipt = await screen.findByRole("dialog", { name: "Paid receipt" });
  expect(post).toHaveBeenCalledWith("cycles", "books.counter.sale", expect.objectContaining({
    amount_paid: "12.45", payment: "credit", tax_rate: "8.25", cash_tendered: undefined,
    credit: { ...destination, available: "25.98", amount: "12.45" },
  }));
  expect(receipt).toHaveTextContent("Total paid$12.45");
  expect(receipt).toHaveTextContent("CM-501 · Jan 5, 2026");
  expect(receipt).toHaveTextContent("Store credit used$12.45");
  expect(receipt).toHaveTextContent("Credit left at sale$13.53");
  expect(receipt).not.toHaveTextContent(/NW-1|Credit to use|Credit after sale/);
  expect(receipt).not.toHaveTextContent("Paid by card");
  expect(receipt).not.toHaveTextContent("Cash received");
});

it.each(["cash", "card"] as const)("takes only the remaining amount by %s after credit", async payment => {
  const cash = payment === "cash";
  const post = vi.spyOn(bomcadApi, "booksOp")
    .mockResolvedValueOnce({ invoices: [{ ...memo, open_amount: "-13.53" }] })
    .mockResolvedValueOnce(paid(payment, cash ? "20.00" : undefined));
  open();
  await pickCredit();
  expect(screen.getByRole("dialog")).toHaveTextContent("Credit available$13.53");
  expect(screen.getByRole("dialog")).not.toHaveTextContent(/Credit to use|Credit after sale|Store credit used/);
  enter("Sales tax (%)", "8.25");
  expect(screen.getByRole("dialog")).toHaveTextContent("Credit to use$13.53");
  expect(screen.getByRole("dialog")).toHaveTextContent("Credit after sale$0.00");
  expect(screen.getByRole("dialog")).toHaveTextContent("Balance due$12.45");
  expect(screen.getByLabelText("Pay balance by")).toHaveValue("");
  expect(screen.getByRole("button", { name: "Record payment" })).toBeDisabled();
  enter("Pay balance by", payment);
  const record = screen.getByRole("button", { name: cash ? "Record $12.45 cash" : "Record $12.45 by card" });
  if (cash) {
    expect(screen.getByLabelText("Cash received")).toHaveAttribute("placeholder", "Exact · $12.45");
    enter("Cash received", "12.44");
    expect(record).toBeDisabled();
    enter("Cash received", "20");
    expect(screen.getByRole("dialog")).toHaveTextContent("Change due$7.55");
  }
  fireEvent.click(record);
  const receipt = await screen.findByRole("dialog", { name: "Paid receipt" });
  expect(post).toHaveBeenCalledWith("cycles", "books.counter.sale", expect.objectContaining({
    amount_paid: "25.98", payment, cash_tendered: cash ? "20.00" : undefined,
    credit: { ...destination, available: "13.53", amount: "13.53" },
  }));
  expect(receipt).toHaveTextContent("Credit left at sale$0.00");
  expect(receipt).toHaveTextContent("Total paid$25.98");
  expect(receipt).toHaveTextContent(cash ? "Cash applied$12.45" : "Paid by card$12.45");
  if (cash) expect(receipt).toHaveTextContent("Change due$7.55");
});

it("requires a fresh choice when another sale spends some of the selected credit", async () => {
  const post = vi.spyOn(bomcadApi, "booksOp")
    .mockResolvedValueOnce({ invoices: [memo] })
    .mockRejectedValueOnce(new BomcadApiError(409, "conflict", "The credit balance has changed."))
    .mockResolvedValueOnce({ invoices: [{ ...memo, open_amount: "-13.53" }] });
  open();
  enter("Sales tax (%)", "8.25");
  await pickCredit();
  fireEvent.click(screen.getByRole("button", { name: "Apply store credit" }));
  const revised = await screen.findByRole("button", { name: /Nell West.*CM-501/ });
  expect(revised).toHaveTextContent("$13.53");
  expect(screen.getByRole("button", { name: "Apply store credit" })).toBeDisabled();
  fireEvent.click(revised);
  expect(screen.getByRole("dialog")).toHaveTextContent("Balance due$12.45");
  expect(post).toHaveBeenCalledTimes(3);
});

it("preserves the memo and payment split on a disconnected receipt retry", async () => {
  const post = vi.spyOn(bomcadApi, "booksOp")
    .mockResolvedValueOnce({ invoices: [{ ...memo, open_amount: "-13.53" }] })
    .mockRejectedValueOnce(new TypeError("Offline"))
    .mockResolvedValueOnce(paid("card"));
  const { unmount } = open();
  enter("Sales tax (%)", "8.25");
  await pickCredit();
  enter("Pay balance by", "card");
  fireEvent.click(screen.getByRole("button", { name: "Record $12.45 by card" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("No confirmation");
  unmount();
  open();
  expect(await screen.findByText("Nell West · CM-501 · Jan 5, 2026")).toBeVisible();
  expect(screen.getByRole("dialog")).toHaveTextContent("Card$12.45");
  fireEvent.click(screen.getByRole("button", { name: "Retry $25.98 sale" }));
  const receipt = await screen.findByRole("dialog", { name: "Paid receipt" });
  expect(receipt).toHaveTextContent("Paid by card$12.45");
  expect(receipt).toHaveTextContent("CM-501 · Jan 5, 2026");
  expect(post.mock.calls[2]).toEqual(post.mock.calls[1]);
});

it("uses the currency's smallest unit when comparing the credit with the sale", () => {
  expect(creditAmounts("12.456", "12.455", "KWD")).toEqual({
    amount: "12.455", remaining: "0.000", balance: "0.001", covered: false,
  });
  expect(creditAmounts("125", "250", "JPY")).toEqual({
    amount: "125", remaining: "125", balance: "0", covered: true,
  });
  expect(creditAmounts("12.45", "12.455", "USD")).toBeUndefined();
});
