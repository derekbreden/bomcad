import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { bomcadApi } from "../../api/client";
import { jsonResp, renderLive } from "../../test/liveView";
import type { PickupRequest } from "../../types/counter";
import { SalesCpqView } from "./SalesCpqView";

afterEach(() => {
  cleanup();
  sessionStorage.clear();
  vi.restoreAllMocks();
});

const ok = (data: unknown) => jsonResp({ ok: true, data });
const shelf = { storage_location: "Lights", lot_id: "A", available: "2" };

function shop(onPickup?: (body: PickupRequest) => Response | undefined) {
  const state = { shipped: false, taxExempt: false, version: 7, shelves: [shelf], posts: [] as PickupRequest[] };
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const order = {
      id: "SO1", company: "US01", customer_id: "NELL", plant_id: "P100", currency: "USD",
      status: state.shipped ? "shipped" : "confirmed", order_date: "2026-12-10", requested_date: "2026-12-22",
      lines: [{
        line_no: 4, item_id: "FF-R", description: "Firefly USB light", qty_ordered: "2",
        qty_shipped: state.shipped ? "2" : "0", unit: "ea", unit_price: "24.00",
      }],
    };
    const status = { can_ship: false, error_count: 1, warning_count: 0 };
    const other = { ...order, id: "SO2", status: "confirmed", lines: [{ ...order.lines[0], qty_shipped: "0" }] };
    if (path.endsWith("/master/sales-orders")) return ok({ items: [order, other].map(data => ({
      id: data.id, version: state.version, data,
    })) });
    if (path.endsWith("/readiness-summary")) return ok({
      by_order: { SO1: status, SO2: status }, open_orders: 2, ready_to_ship: 0, needs_attention: 2, open_order_value: "96",
    });
    if (path.endsWith("/diagnostics")) return ok({
      order: path.includes("/SO2/") ? other : order,
      ...status, customer: { id: "NELL", name: "Nell West", tax_exempt: state.taxExempt }, line_availability: [],
      blockers: [{ code: "MISSING_SHIP_TO", severity: "error", detail: "No delivery address." }],
      pickup: state.shipped && path.includes("/SO1/") ? undefined :
        { order_version: state.version, line_no: 4, plant: "P200", shelves: state.shelves },
    });
    if (path.endsWith("/tenants/cycles/sales/orders/SO1/pickup") && init?.method === "POST") {
      const body: PickupRequest = JSON.parse(String(init.body));
      state.posts.push(body);
      const error = onPickup?.(body);
      if (error) return error;
      state.shipped = true;
      const total = body.tax_rate === "0" ? "48.00" : "51.96";
      return ok({
        invoice_id: body.receipt_id, date: body.date, customer_name: "Nell West", customer_id: "NELL",
        subtotal: "48", tax_amount: body.tax_rate === "0" ? "0" : "3.96", grand_total: total,
        amount_paid: (Number(total) - Number(body.credit?.amount ?? 0)).toFixed(2),
        lines: [{ description: "Firefly USB light", quantity: body.quantity, unit_price: body.unit_price }],
        counter_sale: { ...body, pickup: { order_id: "SO1", shipment_id: "S1", order_version: 7, line_no: 4 } },
      });
    }
    return ok({ items: [], quotes: [], families: [], positions: [], members: [], escalations: [] });
  });
  return state;
}

async function showOrder(id = "SO1") {
  renderLive("cycles", "enterprise_mfg", <SalesCpqView />, {
    capabilities: { can_write_sales: true, can_post_stock: true, can_post_invoice: true, can_post_journal: true },
  });
  fireEvent.click(await screen.findByTestId("so-mobile-card-" + id));
  const panel = await screen.findByTestId("sales-order-detail-panel");
  await within(panel).findByRole("heading", { name: "Nell West" });
  return within(panel);
}

const enter = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });

async function checkout(rate: string | null = "8.25") {
  fireEvent.click((await showOrder()).getByRole("button", { name: "Collect payment at pickup" }));
  const drawer = await screen.findByRole("dialog", { name: "Order pickup" });
  if (rate !== null) enter("Sales tax (%)", rate);
  return drawer;
}

const complete = () => screen.getByRole("button", { name: "Complete pickup" });
const receipt = () => screen.findByRole("dialog", { name: "Paid receipt" });

it("collects an order without a delivery address, locking its price and taking the whole quantity from one shelf", async () => {
  const store = shop();
  store.shelves.push({ ...shelf, lot_id: "SHORT", available: "1" }, { ...shelf, lot_id: "B" });
  const drawer = await checkout();
  expect(drawer).toHaveTextContent("Nell West");
  expect(drawer).toHaveTextContent("2 ea × $24.00");
  expect(within(drawer).queryByLabelText(/Quantity|Unit price/)).toBeNull();
  expect(within(drawer).queryByRole("option", { name: /SHORT/ })).toBeNull();
  expect(within(drawer).getByRole("option", { name: /P200.*Lights.*Lot B/ })).toHaveValue("1");
  expect(complete()).toBeDisabled();
  enter("Pick up from", "1");
  enter("Cash received", "60");
  expect(drawer).toHaveTextContent("Total $51.96");
  expect(drawer).toHaveTextContent("Change due$8.04");
  fireEvent.click(complete());
  const paid = await receipt();
  expect(paid).toHaveTextContent("Nell West");
  expect(paid).toHaveTextContent("Change due$8.04");
  expect(store.posts).toEqual([{
    company: "US01", customer_id: "NELL", part_id: "FF-R", order_version: 7, line_no: 4,
    plant: "P200", storage_location: "Lights", lot_id: "B", quantity: "2", unit_price: "24.00",
    date: expect.any(String), receipt_id: expect.stringMatching(/^RCPT-/), currency: "USD", tax_rate: "8.25",
    amount_paid: "51.96", payment: "cash", cash_tendered: "60.00", confirmed: true,
  }]);
  fireEvent.click(within(paid).getByRole("button", { name: "Done" }));
  await waitFor(() => expect(screen.queryByTestId("sales-order-pickup")).toBeNull());
});

it.each([
  { exempt: false, total: "51.96", taxRate: "8.25", due: "$25.98" },
  { exempt: true, total: "48.00", taxRate: "0", due: "$22.02" },
])("uses only this customer's credit and collects $due by card", async ({ exempt, total, taxRate, due }) => {
  const store = shop();
  store.taxExempt = exempt;
  const memo = {
    status: "credit_open", date: "2026-12-01", invoice_id: "CM-501",
    customer_id: "NELL", customer_name: "Nell W.", open_amount: "-25.98",
  };
  vi.spyOn(bomcadApi, "booksOp").mockResolvedValue({ invoices: [
    memo, { ...memo, invoice_id: "CM-502", customer_id: "OTHER", customer_name: "Nell West" },
  ] });
  const drawer = await checkout(exempt ? null : taxRate);
  if (exempt) {
    expect(drawer).toHaveTextContent("Tax exempt · 0%");
    expect(within(drawer).queryByLabelText("Sales tax (%)")).toBeNull();
    expect(drawer).toHaveTextContent("Sales tax $0.00");
  }
  enter("Payment received", "credit");
  const credit = await screen.findByRole("button", { name: /Nell W.*CM-501/ });
  expect(drawer).not.toHaveTextContent("CM-502");
  fireEvent.click(credit);
  expect(drawer).toHaveTextContent("Balance due" + due);
  enter("Pay balance by", "card");
  fireEvent.click(complete());
  expect(await receipt()).toHaveTextContent("Paid by card" + due);
  expect(store.posts[0]).toMatchObject({
    payment: "card", amount_paid: total, tax_rate: taxRate, customer_id: "NELL",
    credit: { customer_id: "NELL", customer_name: "Nell W.", credit_id: "CM-501", amount: "25.98", available: "25.98" },
  });
});

it("rechecks an exemption on the same order and recovers the original zero-tax receipt after a lost reply", async () => {
  const store = shop(() => {
    if (!store.shipped) {
      store.shipped = true;
      store.taxExempt = false;
      throw new TypeError("Connection lost");
    }
    return undefined;
  });
  const order = await showOrder();
  fireEvent.click(order.getByRole("button", { name: "Close order drawer" }));
  store.taxExempt = true;
  fireEvent.click(await screen.findByTestId("so-mobile-card-SO1"));
  await waitFor(() => expect(screen.getByTestId("sales-order-pickup")).toBeEnabled());
  fireEvent.click(screen.getByTestId("sales-order-pickup"));
  const drawer = await screen.findByRole("dialog", { name: "Order pickup" });
  expect(drawer).toHaveTextContent("Total $48.00");
  enter("Cash received", "50");
  expect(drawer).toHaveTextContent("Change due$2.00");
  fireEvent.click(complete());
  await within(drawer).findByRole("button", { name: "Retry $48.00 cash sale" });
  cleanup();
  fireEvent.click((await showOrder()).getByRole("button", { name: "Check pickup payment" }));
  fireEvent.click(await screen.findByRole("button", { name: "Retry $48.00 cash sale" }));
  const paid = await receipt();
  expect(paid).toHaveTextContent("Change due$2.00");
  expect(store.posts[0]).toMatchObject({ tax_rate: "0", amount_paid: "48.00", cash_tendered: "50.00" });
  expect(store.posts[1]).toEqual(store.posts[0]);
});

it("reviews a changed tax status before collecting an unconfirmed sale even at the same order version", async () => {
  const store = shop(() => {
    if (store.posts.length === 1) throw new TypeError("Connection lost");
    return undefined;
  });
  const drawer = await checkout();
  fireEvent.click(complete());
  await within(drawer).findByRole("button", { name: /Retry/ });
  cleanup();
  store.taxExempt = true;
  const order = await showOrder();
  fireEvent.click(order.getByTestId("sales-order-pickup"));
  expect(await screen.findByText(/tax status changed/)).toBeVisible();
  expect(screen.queryByRole("button", { name: /Retry/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Review pickup" }));
  expect(screen.getByRole("dialog", { name: "Order pickup" })).toHaveTextContent("Total $48.00");
  fireEvent.click(complete());
  await receipt();
  expect(store.posts.map(post => post.tax_rate)).toEqual(["8.25", "0"]);
  expect(store.posts.map(post => post.amount_paid)).toEqual(["51.96", "48.00"]);
  expect(store.posts.map(post => post.order_version)).toEqual([7, 7]);
});

it("recovers a lost confirmation with the same receipt after the order has shipped", async () => {
  const store = shop(() => {
    if (store.posts.length === 1) {
      store.shipped = true;
      throw new TypeError("Connection lost");
    }
    return undefined;
  });
  const drawer = await checkout();
  enter("Payment received", "card");
  fireEvent.click(complete());
  await within(drawer).findByRole("button", { name: /Retry/ });
  cleanup();
  expect((await showOrder("SO2")).getByTestId("sales-order-pickup")).toHaveTextContent("Collect payment at pickup");
  cleanup();
  const check = (await showOrder()).getByRole("button", { name: "Check pickup payment" });
  fireEvent.click(check);
  fireEvent.click(await screen.findByRole("button", { name: "Retry $51.96 card sale" }));
  expect(await receipt()).toHaveTextContent(store.posts[0].receipt_id);
  expect(store.posts).toEqual([store.posts[0], store.posts[0]]);
  cleanup();
  expect((await showOrder()).queryByTestId("sales-order-pickup")).toBeNull();
});

it("requires a fresh order after a conflicting payment instead of replaying the stale amount", async () => {
  const store = shop(() => {
    if (store.posts.length === 1) {
      store.version++;
      return jsonResp({ ok: false, error: { code: "conflict", message: "The order changed." } }, 409);
    }
  });
  const drawer = await checkout();
  fireEvent.click(complete());
  await waitFor(() => expect(within(drawer).queryByRole("button", { name: "Complete pickup" })).toBeNull());
  expect(drawer).toHaveTextContent("The order changed.");
  fireEvent.click(within(drawer).getByRole("button", { name: "Back to order" }));
  fireEvent.click(await screen.findByTestId("sales-order-pickup"));
  enter("Sales tax (%)", "8.25");
  fireEvent.click(complete());
  await receipt();
  expect(store.posts.map(post => post.order_version)).toEqual([7, 8]);
  expect(store.posts[1].receipt_id).not.toBe(store.posts[0].receipt_id);
});
