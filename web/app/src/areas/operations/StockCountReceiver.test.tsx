import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { loadBrowserRecords } from "../../data/browserRecords";
import { personalStockCompany } from "../../lib/browserSample";
import { peekNavHint } from "../../lib/navHints";
import { FrameContext } from "../../receive/frame";
import { recordSampleMovement } from "./InventorySample";
import { saveSampleOrder } from "./SalesSampleOrders";
import { stockArrival } from "./stockArrival";
import { newStockCount, stockOf, type StockFields } from "./stockCounts";
import { StockCountReceiver } from "./StockCountReceiver";

const navigate = vi.fn();
vi.mock("../../state/AppStateContext", () => ({
  useAppState: () => ({ activeTenant: "shop", activeTenantObj: { companies: ["WEST"] }, liveAuthenticated: true, navigate }),
  useCapabilities: () => ({ can_post_stock: true, is_agent: false }),
}));

const { slug: tenant, code: company } = personalStockCompany;
const plant = "US01-01";

/** Jo's stock: tubes in bin A with two on the repair bench, a pump nobody has counted yet, and a hold for Leah. */
function jo(): StockFields {
  const client = new QueryClient();
  loadBrowserRecords(client);
  const item = (sku: string, name: string, cost: string, price: string) =>
    ({ id: sku, sku, name, company, kind: "purchased" as const, base_unit: "ea", standard_unit_cost_6dp: cost, default_sell_price: price });
  recordSampleMovement(client, { tenant, company, plant, part: "TUBE-700", name: "700x25c tube, Presta", lot: "", unit: "ea",
    currency: "USD", price: "4.20", location: "Tube bin A", difference: "12", reason: "Owned at the start", opening: true,
    newItem: item("TUBE-700", "700x25c tube, Presta", "4.20", "9.99") });
  recordSampleMovement(client, { tenant, company, plant, part: "PUMP-MINI", name: "Mini pump", lot: "", unit: "ea",
    currency: "USD", price: "11.00", location: "Counter", difference: "3", reason: "Owned at the start", opening: true,
    newItem: item("PUMP-MINI", "Mini pump", "11.00", "24.00") });
  client.setQueryData(["master-customers-cpq", tenant], { items: [
    { id: "C-LEAH", version: 1, data: { id: "C-LEAH", company, code: "C-LEAH", name: "Leah Ortiz" } },
    { id: "C-SAM", version: 1, data: { id: "C-SAM", company, code: "C-SAM", name: "Sam Diaz", phone: "555-0101" } },
  ] });
  saveSampleOrder(client, tenant, {
    id: "SO-LEAH", company, plant_id: plant, customer_id: "C-LEAH", order_date: "2026-12-17", requested_date: "2026-12-18",
    currency: "USD", status: "confirmed", payment_terms_days: 0,
    lines: [{ line_no: 1, item_id: "TUBE-700", description: "700x25c tube, Presta", qty_ordered: "7", qty_shipped: "0", unit: "ea", unit_price: "9.99" }],
  });
  const fields = stockOf(client);
  const shelf = fields.positions.find(row => row.part_id === "TUBE-700")!;
  return { ...fields, positions: [
    ...fields.positions.map(row => row === shelf ? { ...row, on_hand: "10", available: "10", total_value: "42.00" } : row),
    { ...shelf, storage_location: "Repair bench", bucket: { kind: "blocked" }, on_hand: "2", available: "0", total_value: "8.40" },
  ] };
}

it("opens each new part with all it has at its main shelf, then moves the rest to the other one", () => {
  const arrival = stockArrival(jo(), { items: ["pump-mini"], customers: [] });
  expect(arrival.existing.map(item => item.id)).toEqual(["PUMP-MINI"]);
  expect(arrival.opening).toEqual([{ part_id: "TUBE-700", name: "700x25c tube, Presta", storage_location: "Tube bin A",
    qty: "12", unit: "ea", unit_cost: "4.2", sell_price: "9.99" }]);
  expect(arrival.moves).toEqual([{ part: "TUBE-700", from: "Tube bin A", to: "Repair bench", qty: "2", unit: "ea" }]);
  expect(arrival.holds.map(hold => hold.id)).toEqual(["SO-LEAH"]);
});

it("brings the stock into the company, matching the customers it has, and opens Inventory", async () => {
  const stock = { ...newStockCount(), draft: jo() };
  const posted: { path: string; body: Record<string, unknown> }[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    const path = String(url).split("?")[0].replace(/^.*\/api/, "");
    if (options?.method === "POST") posted.push({ path, body: JSON.parse(String(options.body)) });
    const data = options?.method === "POST" ? { id: "x" }
      : path.endsWith("/master/customers") ? { items: [{ id: "CUST-LEAH-ORTIZ", version: 1, archived: false,
        data: { id: "CUST-LEAH-ORTIZ", name: "Leah Ortiz", company: "WEST" } }] }
      : path.endsWith("/master/plants") ? { items: [{ id: "WEST-01", version: 1, archived: false,
        data: { plant_id: "WEST-01", company: "WEST", name: "Shop" } }] }
      : { items: [] };
    return new Response(JSON.stringify({ ok: true, data }), { headers: { "Content-Type": "application/json" } });
  }));
  const finish = vi.fn();
  render(<QueryClientProvider client={new QueryClient()}>
    <FrameContext.Provider value={{ title: "Bring in a stock count", subtitle: "West Cycles", close: vi.fn(), chooser: null }}>
      <StockCountReceiver work={stock} files={[]} tenant="shop" company={{ code: "WEST", name: "West Cycles", currency: "USD" }} finish={finish} />
    </FrameContext.Provider>
  </QueryClientProvider>);
  expect(await screen.findByText("0 already in West Cycles · 2 new")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Add 2 parts" }));
  await waitFor(() => expect(finish).toHaveBeenCalled());

  expect(posted.map(request => request.path)).toEqual([
    "/tenants/shop/ledger/opening-stock", "/tenants/shop/ledger/movements",
    "/tenants/shop/master/customers", "/tenants/shop/sales/orders/SO-LEAH/hold",
  ]);
  expect(posted[0].body).toMatchObject({ company: "WEST", plant: "WEST-01", rows: [
    { part_id: "TUBE-700", qty: "12", storage_location: "Tube bin A" }, { part_id: "PUMP-MINI", qty: "3", storage_location: "Counter" },
  ] });
  expect(posted[1].body).toMatchObject({ movement_type: "311", storage_location: "Tube bin A", dest_storage_location: "Repair bench", qty: "2" });
  expect(posted[2].body).toMatchObject({ id: "CUST-SAM-DIAZ", name: "Sam Diaz", company: "WEST", phone: "555-0101" });
  expect(posted[3].body).toMatchObject({ id: "SO-LEAH", company: "WEST", plant_id: "WEST-01", customer_id: "CUST-LEAH-ORTIZ",
    lines: [{ item_id: "TUBE-700", qty_ordered: "7" }] });
  expect(peekNavHint("bomcad.inventory.tab")).toBe("shelf");
  expect(navigate).toHaveBeenCalledWith("ops.inventory");
  vi.unstubAllGlobals();
});
