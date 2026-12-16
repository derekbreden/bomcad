import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { bomcadApi } from "../../api/client";
import { PropertiesInspector } from "../../components/PropertiesInspector";
import { useOfflineSync } from "../../offline/useOfflineSync";
import { jsonResp, renderLive } from "../../test/liveView";
import { MoneyInView } from "../books/MoneyInView";
import { CounterSaleDrawer, type CounterItem } from "./CounterSale";

const shelf = { plant: "Main", storageLocation: "Blue", lotId: "A", available: "4" };
const yarn: CounterItem = { partId: "WOOL", name: "Blue wool", unit: "ea", price: "8.50", shelves: [shelf] };
const needles: CounterItem = {
  partId: "N4", name: "Bamboo needles", unit: "pair", price: "10",
  shelves: [{ ...shelf, storageLocation: "Tools", lotId: "", serialNo: "N007" }],
};
const ribbon: CounterItem = { partId: "RB", name: "Satin ribbon", unit: "m", price: "4", shelves: [shelf] };
const paid = {
  invoice_id: "RC-201", date: "2026-01-02", status: "paid", customer_name: "Walk-in",
  subtotal: "27", tax_amount: "0", grand_total: "27", amount_paid: "27", open_amount: "0",
  lines: [yarn, needles].map((item, i) => ({
    part_id: item.partId, description: item.name, quantity: i ? "1" : "2", unit_price: item.price,
  })),
  counter_sale: {
    company: "US01", plant: "Main", currency: "USD", payment: "cash",
    items: [yarn, needles].map(({ partId, unit, shelves: [location] }, i) => ({
      part_id: partId, unit, storage_location: location.storageLocation, lot_id: location.lotId,
      serial_no: location.serialNo, subtotal: i ? "10" : "17", tax_amount: "0",
    })),
  },
};
const button = (name: string | RegExp) => screen.getByRole("button", { name });
const enter = (label: string | RegExp, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });

function open() {
  const onClose = vi.fn();
  renderLive("wool", "smb_general", <CounterSaleDrawer item={yarn} company="US01" currency="USD"
    find={(term, _, exclude) => [needles, ribbon].filter(item => !exclude.has(item.partId) && item.name.includes(term))}
    onOrder={vi.fn()} onSaved={vi.fn()} onClose={onClose} />);
  enter("Sales tax (%)", "0");
  enter("Quantity (ea)", "2");
  return onClose;
}
afterEach(() => {
  vi.restoreAllMocks();
  sessionStorage.clear();
  localStorage.clear();
});

it("keeps payment and order actions out of item search and restores the sale on cancellation", () => {
  const post = vi.spyOn(bomcadApi, "booksOp");
  const close = open();
  enter("Unit price (USD)", "8.25");
  enter("Sales tax (%)", "5");
  enter("Cash received", "20");
  expect(button("Record cash sale")).toBeEnabled();
  for (const action of ["Cancel", "Escape", "Close"]) {
    fireEvent.click(button("Add another item"));
    const search = screen.getByLabelText("Add another item");
    expect(search).toHaveFocus();
    expect(search.closest("form")).toBeNull();
    expect(screen.queryByRole("button", { name: /Record cash sale|Hold for pickup|Create sales order/ })).toBeNull();
    enter("Add another item", "no match");
    fireEvent.keyDown(search, { key: "Enter" });
    expect(screen.getByRole("status")).toHaveTextContent("No matching items");
    if (action === "Escape") fireEvent.keyDown(search, { key: "Escape" });
    else fireEvent.click(button(action));
    expect(screen.getByLabelText("Quantity (ea)")).toHaveValue("2");
    expect(screen.getByLabelText("Unit price (USD)")).toHaveValue("8.25");
    expect(screen.getByLabelText("Sales tax (%)")).toHaveValue("5");
    expect(screen.getByLabelText("Cash received")).toHaveValue("20");
    expect(button("Record cash sale")).toBeEnabled();
  }
  expect(close).not.toHaveBeenCalled();
  expect(post).not.toHaveBeenCalled();
});

it("counts two skeins and a pair as three, keeping a cut of ribbon separate", async () => {
  const post = vi.spyOn(bomcadApi, "booksOp").mockResolvedValue(paid);
  open();
  fireEvent.click(button("Add another item"));
  fireEvent.click(button(/Bamboo needles/));
  expect(screen.getByText("3 items")).toBeVisible();
  fireEvent.click(button("Add another item"));
  fireEvent.click(button(/Satin ribbon/));
  enter("Quantity (m)", "0.375000");
  expect(screen.getByText("3 items · 0.375 m")).toBeVisible();
  enter("Quantity (m)", "");
  expect(screen.getByText("3 lines")).toBeVisible();
  expect(button("Record cash sale")).toBeDisabled();
  fireEvent.click(button("Remove Satin ribbon"));
  fireEvent.click(button("Record cash sale"));
  const receipt = await screen.findByRole("dialog", { name: "Paid receipt" });
  expect(receipt).toHaveTextContent("3 items");
  expect(receipt).toHaveTextContent("WOOL · Lot A · Blue");
  expect(receipt).toHaveTextContent("N4 · Serial N007 · Tools");
  expect(receipt).toHaveTextContent("1 pair × $10.00");
  expect(post.mock.calls[0][2]).toMatchObject({
    lines: [{ part_id: "WOOL", quantity: "2", lot_id: "A" }, { part_id: "N4", quantity: "1", serial_no: "N007" }],
  });
});

function Books() {
  return <><MoneyInView offlineSync={useOfflineSync("wool")} /><PropertiesInspector /></>;
}

it("keeps sold units and the remaining return distinct, posting only the selected receipt line", async () => {
  const returned = { credit_id: "CM-12", date: paid.date, quantity: "1", line_no: 1 };
  const invoice = { ...paid, counter_sale: { ...paid.counter_sale, returns: [returned] } };
  const posts: unknown[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    if (String(input).endsWith("/books.invoices.credit")) posts.push(JSON.parse(String(init?.body)));
    const data = String(input).endsWith("/books.invoices.list") ? { invoices: [invoice] } : [];
    return jsonResp({ ok: true, data });
  });
  renderLive("wool", "smb_general", <Books />, { capabilities: { can_post_journal: true } });
  const row = await screen.findByRole("row", { name: /RC-201/ });
  expect(row).toHaveTextContent("3 items");
  fireEvent.click(row);
  const detail = await screen.findByTestId("properties-inspector");
  expect(detail).toHaveTextContent("3 items");
  expect(detail).toHaveTextContent("1 × Blue wool · WOOL · Lot A");
  expect(detail).toHaveTextContent("Bamboo needles · N4 · Serial N007");
  expect(detail).toHaveTextContent("1 pair × $10.00");
  fireEvent.click(within(detail).getByRole("button", { name: "Return" }));
  const choices = screen.getByLabelText("Item to return");
  expect(within(choices).getByRole("option", { name: "Blue wool · 2 sold · WOOL · Lot A" })).toBeVisible();
  expect(screen.getByLabelText("Return quantity · 1 available")).toHaveValue(1);
  const pair = within(choices).getByRole("option", { name: "Bamboo needles · 1 pair sold · N4 · Serial N007" });
  enter("Item to return", pair.getAttribute("value")!);
  enter("Name for the credit", "Sally Reed");
  enter(/Return quantity/, "0.5");
  expect(button(/Issue credit/)).toBeDisabled();
  enter(/Return quantity/, "1");
  fireEvent.click(button(/Issue credit/));
  await waitFor(() => expect(screen.queryByTestId("return-sale")).toBeNull());
  expect(posts).toEqual([expect.objectContaining({
    source_receipt_id: "RC-201", source_receipt_line: 2, rma_restock: { part_id: "N4", quantity: "1", destination: "fg" },
  })]);
});
