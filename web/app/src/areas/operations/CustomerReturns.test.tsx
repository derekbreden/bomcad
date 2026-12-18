import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { jsonResp, renderLive } from "../../test/liveView";
import { CustomerReturns, type CustomerRma } from "./CustomerReturns";

const customer = { id: "CUST-1", name: "Midwest Pump" };
const line = {
  line_no: 1, item_id: "VALVE", description: "Check valve", qty_authorized: "3", unit_price: "120.00",
  destination: "fg" as const,
};
const waiting: CustomerRma = {
  id: "RMA-00001", customer_id: "CUST-1", currency: "USD", status: "authorized", reason: "Seals leak",
  authorized_total: "360.00", received_total: "0.00", created_at: "2026-06-09T10:00:00Z",
  lines: [{ ...line, qty_received: "0", qty_remaining: "3" }], receipts: [],
};
const shelved = {
  part_id: "VALVE", name: "Check valve", quantity: "3", destination: "fg" as const, plant: "US-01",
  storage_location: "MAIN", value: "135.00",
};
const received: CustomerRma = {
  ...waiting, status: "received", received_total: "360.00",
  lines: [{ ...line, qty_received: "3", qty_remaining: "0" }],
  receipts: [{ posting_date: "2026-06-10", goods: [shelved] }],
};
const credited: CustomerRma = {
  ...received, id: "RMA-00002", status: "credited", credit_id: "CR-9", credit_total: "240.00",
  created_at: "2026-06-01T10:00:00Z",
};
const books = [
  { invoice_id: "CR-9", customer_id: "CUST-1", customer_name: "Midwest Pump", date: "2026-06-11",
    grand_total: "-240.00", open_amount: "0.00", status: "applied", rma_id: "RMA-00002",
    lines: [{ part_id: "VALVE", description: "Return RMA-00002 · Bent", quantity: "2", unit_price: "120", is_service: false }] },
  { invoice_id: "CR-747", customer_id: "CUST-1", customer_name: "Midwest Pump", date: "2026-06-05",
    grand_total: "-25.00", open_amount: "-25.00", status: "credit_open",
    lines: [{ part_id: "RL25", description: "Unopened rear light", quantity: "1", unit_price: "25", is_service: false }] },
  { invoice_id: "CR-800", customer_id: "CUST-1", customer_name: "Midwest Pump", date: "2026-06-06",
    grand_total: "-10.00", open_amount: "-10.00", status: "credit_open",
    lines: [{ part_id: "", description: "Goodwill", quantity: "1", unit_price: "10", is_service: true }] },
  { invoice_id: "INV-1", customer_id: "CUST-1", customer_name: "Midwest Pump", date: "2026-06-01",
    grand_total: "480.00", open_amount: "120.00", status: "partial", lines: [] },
];

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

function open(rmas: CustomerRma[], answer: (path: string, body: unknown) => unknown = () => ({})) {
  const posted: Array<{ path: string; body: unknown }> = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = new URL(String(input), "http://bomcad.test");
    const body = init?.body ? JSON.parse(String(init.body)) : undefined;
    if (init?.method === "POST" && !url.pathname.endsWith("/books.invoices.list")) {
      posted.push({ path: url.pathname, body });
      return jsonResp({ ok: true, data: answer(url.pathname, body) });
    }
    const data = url.pathname.endsWith("/crm/rmas") ? { rmas }
      : url.pathname.endsWith("/books.invoices.list") ? { invoices: books }
      : url.pathname.endsWith("/ledger/stock") ? { positions: [
        { part_id: "VALVE", plant: "US-01", storage_location: "MAIN", bucket: "unrestricted", unit_cost: "45.000000" },
      ] }
      : url.pathname.endsWith("/master/items") ? { items: [], total: 0 }
      : {};
    return jsonResp({ ok: true, data });
  });
  renderLive("cycles", "smb_general", <CustomerReturns tenant="cycles" company="US01" customer={customer} orders={[]}
    onOpenOrder={() => {}} onOpenBooksReceivables={() => {}} onToast={() => {}} onError={() => {}} />,
  { capabilities: { can_post_stock: true, can_post_journal: true, can_write_sales: true } });
  return posted;
}

it("shows a return started in Money In beside the returns from Sales, with the credit's numbers", async () => {
  open([received, credited]);
  const fromSales = await screen.findByTestId("return-row-RMA-00002");
  expect(fromSales).toHaveTextContent("Credited on CR-9");
  expect(fromSales).toHaveTextContent("Applied");
  expect(fromSales).toHaveTextContent("$240.00");
  expect(await screen.findByTestId("return-row-CR-747")).toHaveTextContent("Unopened rear light");
  expect(screen.getByTestId("return-row-CR-747")).toHaveTextContent("$25.00");
  expect(screen.getByTestId("return-row-CR-747")).toHaveTextContent("Credit available");
  expect(screen.queryByTestId("return-row-CR-9")).toBeNull();
  expect(screen.queryByTestId("return-row-CR-800")).toBeNull();
  expect(screen.getByTestId("return-row-RMA-00001")).toHaveTextContent("Received");
});

it("receives part of a return with where it goes and what it cost", async () => {
  const posted = open([waiting], () => ({ rma: waiting, goods: [{ ...shelved, quantity: "2", value: "90.00" }] }));
  fireEvent.click(await screen.findByRole("button", { name: "Receive" }));
  const drawer = await screen.findByTestId("receive-return");
  await waitFor(() => expect(within(drawer).getByLabelText("Cost per item")).toHaveValue(45));
  expect(drawer).toHaveTextContent("US-01 · MAIN");
  fireEvent.change(within(drawer).getByLabelText("Quantity received"), { target: { value: "2" } });
  fireEvent.click(within(drawer).getByRole("button", { name: "Receive" }));
  await waitFor(() => expect(posted).toHaveLength(1));
  expect(posted[0].path).toBe("/api/tenants/cycles/crm/rmas/RMA-00001/receive");
  expect(posted[0].body).toMatchObject({
    company: "US01",
    lines: [{ item_id: "VALVE", qty_received: "2", destination: "fg", unit_cost: "45" }],
  });
});

it("credits a received return from the Money In drawer without restocking it", async () => {
  const posted = open([received], () => ({ rma: received, credit: {} }));
  fireEvent.click(await screen.findByRole("button", { name: "Credit" }));
  const drawer = await screen.findByTestId("credit-memo-rma-drawer");
  expect(drawer).toHaveTextContent("Credit return RMA-00001");
  expect(drawer).toHaveTextContent("Returned · 3 × Check valve back on the shelf");
  expect(within(drawer).queryByText("Return an item to inventory")).toBeNull();
  expect(within(drawer).getByLabelText("Credit amount")).toHaveValue(360);
  fireEvent.click(within(drawer).getByRole("button", { name: /Issue credit/ }));
  await waitFor(() => expect(posted).toHaveLength(1));
  expect(posted[0].path).toBe("/api/tenants/cycles/crm/rmas/RMA-00001/credit");
  expect(posted[0].body).toMatchObject({
    company: "US01", amount: "360.00", tax_amount: "0.00", description: "Return RMA-00001 · Seals leak",
  });
  expect(posted[0].body).not.toHaveProperty("rma_restock");
});
