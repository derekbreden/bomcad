import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import sunpulse from "../../data/sunpulse.json";
import { loadBrowserRecords } from "../../data/browserRecords";
import { sampleCompanies } from "../../lib/studios";
import { AppStateProvider } from "../../state/AppStateContext";
import type { SalesOrderRecord, StockMovementDto } from "../../types/domain";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { recordSampleMovement, sampleIssue } from "./InventorySample";
import { SampleBuild } from "./SampleBuild";
import { SampleShipment, shipSampleOrder } from "./SampleShipment";
import { finishBuild, orderBuild } from "./orderBuild";
import { checkSampleStock, saveSampleOrder } from "./SalesSampleOrders";

vi.mock("../../lib/browserSample", async (original) => ({
  ...await original<typeof import("../../lib/browserSample")>(), inBrowserSample: true,
}));

const { slug, code } = sampleCompanies.hardware_d2c;
const plant = "SP-US01";
const variant = "SP-UNIT-01-B-1001";
const board = "SP-PCBA-01";
const startingValue = Number(sunpulse.ledger.total_value);
const ledgerKey = ["ledger-stock", slug];
const historyKey = ["ledger-movements", slug, ""];
const readyKey = ["sales-order-diagnostics", slug, "SO-1001", code];

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  window.history.replaceState(null, "", "/");
});

function setup(quantity = 20, earlier = 0, cores = 0) {
  const requests = vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected network call"));
  window.history.replaceState(null, "", "/try/?studio=bom&sample=" + slug);
  const client = new QueryClient();
  loadBrowserRecords(client);
  if (cores) recordSampleMovement(client, {
    tenant: slug, company: code, plant, part: "SP-CORE-01", name: "Sealed Telemetry Core", unit: "ea",
    location: "WH-MAIN", lot: "PRE-001", receipt: "PO-1", price: "46.50",
    difference: String(cores), currency: "USD", reason: "Preassembled cores",
  });
  const study: QuoteStudy = {
    tenant: slug, company: code, bomId: "BOM-SP-UNIT-01", plant, partId: "SP-UNIT-01", partName: "Ranch monitor",
    unit: "ea", effectiveDate: "2026-12-15", fromRevision: "A", toRevision: "B", quantity,
    currentMaterialCost: quantity * 56.25, materialCost: quantity * 102.75, targetMargin: 30, unitPrice: "146.79",
    materialBasis: [
      { id: "SP-CORE-01", name: "Core", quotedQty: quantity * 2, unitCost: 46.50, unit: "ea" },
      { id: "SP-CLAMP-01", name: "Clamp", quotedQty: quantity, unitCost: 9.75, unit: "ea" },
      { id: "SP-ENC-01", name: "Housing", quotedQty: 0, unitCost: 14.25, unit: "ea" },
      { id: board, name: "Mainboard", quotedQty: 0, unitCost: 28.50, unit: "ea" },
    ],
    components: [{ part_id: "SP-CORE-01", qty_required: String(quantity * 2), unit: "ea" },
      { part_id: "SP-CLAMP-01", qty_required: String(quantity), unit: "ea" }],
    change: "Double the core", description: "Ranch monitor, two cores",
  };
  const order: SalesOrderRecord = {
    id: "SO-1001", company: code, customer_id: "C-RANCH", plant_id: plant, currency: "USD",
    order_date: "2026-12-15", status: "confirmed",
    lines: [{ line_no: 1, item_id: variant, configured_sku: variant, description: study.description,
      configuration_json: { study, additional_batch_cost: "45.00" }, is_configured_mto: true, unit_price: study.unitPrice,
      qty_ordered: String(quantity), qty_shipped: "0", unit: study.unit }],
  };
  if (earlier) saveSampleOrder(client, slug, { ...order, id: "SO-1000", lines: [{
    line_no: 1, item_id: board, description: "Repair boards", unit: "ea", qty_ordered: String(earlier), unit_price: "58.00",
  }] });
  saveSampleOrder(client, slug, order);
  const mount = () => render(
    <QueryClientProvider client={client}>
      <AppStateProvider><SampleBuild order={order} /></AppStateProvider>
    </QueryClientProvider>,
  );
  mount();
  const movements = () => client.getQueryData<{movements: StockMovementDto[]}>(historyKey)?.movements ?? [];
  type Ledger = {positions: {part_id: string; on_hand: string}[]};
  const balance = (part: string) => (client.getQueryData<Ledger>(ledgerKey) ?? client.getQueryDefaults(ledgerKey).initialData as Ledger)
    .positions.reduce((sum, p) => sum + (p.part_id === part ? Number(p.on_hand) : 0), 0);
  return { client, mount, movements, balance, requests, order };
}

it("confirms one shipment against actual cost, preserving the unmodified revision", async () => {
  const { client, order, movements, balance } = setup(1);
  const ship = () => shipSampleOrder(client, slug, code, order.id);
  expect(ship).toThrow(/availability/);
  fireEvent.click(screen.getByRole("button", { name: "Build 1 unit" }));
  await screen.findByText(/1 unit built/);
  render(<QueryClientProvider client={client}><SampleShipment tenant={slug} order={order}/></QueryClientProvider>);
  fireEvent.click(screen.getByRole("button", {name: "Ship order"}));
  expect(balance(variant)).toBe(1);
  fireEvent.click(screen.getByRole("button", {name: "Confirm shipment"}));
  expect(client.getQueryData(["sample-deliveries", slug, code, order.id])).toMatchObject([
    {lines: [{qty: "1", unit_cost: "95.250000"}]},
  ]);
  expect(client.getQueryData(readyKey)).toMatchObject({can_ship: false, order: {status: "shipped"}});
  await waitFor(() => {
    expect(screen.getByRole("region", { name: "Build for this order" })).toHaveTextContent("$95.25 materials");
    expect(screen.queryByText(/Reopen this order/)).not.toBeInTheDocument();
  });
  expect(screen.queryByRole("button", { name: "Build 1 unit" })).not.toBeInTheDocument();
  expect(balance(variant)).toBe(0);
  expect(balance("SP-UNIT-01")).toBe(12);
  expect(balance("SP-WP-BLANK")).toBe(12);
  expect(client.getQueryData(ledgerKey)).toMatchObject({total_value: (startingValue - 95.25).toFixed(2)});
  expect(ship).toThrow(/availability/);
  expect(movements().filter(m => m.sap_code === "601")).toHaveLength(1);
});

it("leaves the entire pick untouched if two lines together exceed one lot", () => {
  const { client, movements, balance } = setup(1);
  const part = {part: board, quantity: 10, unit: "ea"};
  expect(balance(board)).toBe(18);
  expect(() => sampleIssue(client, slug, code, plant, [part, part], "SO-1", "shipment")).toThrow(/available/);
  expect(balance(board)).toBe(18);
  expect(movements()).toHaveLength(0);
});

it("receives a priced shortage, consumes raw lots, and makes only the revised order ready to ship", async () => {
  const { client, movements, balance, mount, requests } = setup();
  expect(screen.getByText(/22 short/)).toBeVisible();
  expect(screen.getByRole("checkbox", { name: /Keep 15/ })).toBeChecked();
  expect(screen.getByRole("button", { name: "Build 20 units" })).toBeDisabled();
  expect(client.getQueryData(readyKey)).toMatchObject({ can_ship: false });
  fireEvent.change(screen.getByLabelText(/Unit cost/), { target: { value: "30" } });
  fireEvent.click(screen.getByRole("button", { name: "Receive 37" }));
  await waitFor(() => expect(screen.getByRole("button", { name: "Build 20 units" })).toBeEnabled());
  expect(balance(board)).toBe(55);
  expect(client.getQueryData(readyKey)).toMatchObject({ can_ship: false });
  fireEvent.click(screen.getByRole("button", { name: "Build 20 units" }));
  expect(await screen.findByText(/20 units built/)).toBeVisible();
  expect(balance(board)).toBe(15);
  expect(balance("SP-ENC-01")).toBe(0);
  expect(balance("SP-CLAMP-01")).toBe(25);
  expect(balance("SP-UNIT-01")).toBe(12);
  expect(balance(variant)).toBe(20);
  expect(movements()[0]).toMatchObject({ part_id: variant, total_value: "1938.00", reference: "SO-1001" });
  expect(movements().filter(m => m.part_id === board && m.movement_type === "GoodsIssueToOrder")).toHaveLength(2);
  fireEvent.click(screen.getByRole("button", { name: "Trace material costs" }));
  const trace = screen.getByRole("region", { name: "Material costs" });
  expect(trace).toHaveTextContent("40 ea × $46.50");
  expect(trace).toHaveTextContent("22 ea × $30.00");
  expect(trace).toHaveTextContent("18 ea × $28.50");
  expect(trace).toHaveTextContent("−$150.00");
  expect(trace).toHaveTextContent("+$33.00");
  expect(trace).toHaveTextContent("−$117.00");
  expect(client.getQueryData(ledgerKey)).toMatchObject({ total_value: (startingValue + 37 * 30).toFixed(2) });
  expect(client.getQueryData(readyKey)).toMatchObject({ can_ship: true });
  cleanup();
  mount();
  expect(screen.queryByRole("button", { name: "Build 20 units" })).toBeNull();
  expect(balance(variant)).toBe(20);
  expect(requests).not.toHaveBeenCalled();
});

it("protects an earlier sale even when the operator releases safety stock", async () => {
  const { balance, client } = setup(20, 4);
  expect(screen.getByText(/26 short/)).toBeVisible();
  fireEvent.click(screen.getByRole("checkbox", { name: /Keep 15/ }));
  fireEvent.click(screen.getByRole("button", { name: "Receive 26" }));
  await waitFor(() => expect(screen.getByRole("button", { name: "Build 20 units" })).toBeEnabled());
  fireEvent.click(screen.getByRole("button", { name: "Build 20 units" }));
  expect(await screen.findByText(/20 units built/)).toBeVisible();
  expect(balance(board)).toBe(4);
  expect(client.getQueryData(["sales-order-diagnostics", slug, "SO-1000", code])).toMatchObject({ can_ship: true });
});

it("can build a small batch entirely from available material and leaves original finished stock in place", async () => {
  const { client, movements, balance } = setup(1);
  expect(screen.queryByRole("button", { name: /Receive/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Build 1 unit" }));
  expect(await screen.findByText(/1 unit built/)).toBeVisible();
  expect(balance("SP-UNIT-01")).toBe(12);
  expect(balance(variant)).toBe(1);
  expect(movements()[0]).toMatchObject({ part_id: variant, total_value: "95.25" });
  expect(client.getQueryData(ledgerKey)).toMatchObject({ total_value: startingValue.toFixed(2) });
});

it("uses completed subassemblies first and issues boards only for the missing cores", async () => {
  const { balance, movements } = setup(2, 0, 3);
  expect(screen.getByText("Make 1")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Build 2 units" }));
  expect(await screen.findByText(/2 units built/)).toBeVisible();
  expect(balance("SP-CORE-01")).toBe(0);
  expect(balance(board)).toBe(17);
  expect(balance("SP-ENC-01")).toBe(39);
  expect(balance(variant)).toBe(2);
  expect(movements()[0]).toMatchObject({ total_value: "201.75" });
});

it("rechecks the order and stops if it closed before the build was recorded", async () => {
  const { client, movements } = setup(1);
  const key = ["master-sales-orders", slug];
  const open = client.getQueryData<{items: {data: SalesOrderRecord}[]}>(key)!.items[0].data;
  client.setQueryData(key, { items: [{ data: { ...open, status: "cancelled" } }] });
  fireEvent.click(screen.getByRole("button", { name: "Build 1 unit" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("Reopen this order");
  expect(movements()).toHaveLength(0);
});

it("keeps a stale stock check from issuing any material or creating a finished SKU", async () => {
  const { client, balance, movements } = setup(1);
  const ledger = client.getQueryDefaults(ledgerKey).initialData as {positions: {part_id: string; available: string}[]};
  client.setQueryData(ledgerKey, { ...ledger, positions: ledger.positions.map(p =>
    p.part_id === board ? { ...p, available: "0" } : p) });
  fireEvent.click(screen.getByRole("button", { name: "Build 1 unit" }));
  expect(await screen.findByRole("alert")).toHaveTextContent(board);
  expect(movements()).toHaveLength(0);
  expect(balance("SP-ENC-01")).toBe(40);
  expect(balance(variant)).toBe(0);
});

it("allocates subassemblies and board stock by order, releasing claims as each batch is built", () => {
  const { client, order, balance } = setup(6, 0, 3);
  const sku = "SP-UNIT-01-B-1002";
  const next = { ...order, id: "SO-1002", lines: [{ ...order.lines[0], item_id: sku, configured_sku: sku }] };
  saveSampleOrder(client, slug, next);
  const boards = (sale: SalesOrderRecord) => orderBuild(client, slug, sale).parts.find(p => p.item.id === board);
  expect(boards(order)).toMatchObject({required: 9, earlier: 0, shortage: 0});
  expect(boards(next)).toMatchObject({required: 12, earlier: 9, shortage: 3});
  expect(() => finishBuild(client, slug, next, new Set([board]))).toThrow(/shortages/);
  const free = () => checkSampleStock(client, slug, {
    company: code, part_id: board, requested_plant: plant, qty_requested: 1,
  }).local_available;
  expect(free()).toBe("0");
  finishBuild(client, slug, order, new Set([board]));
  expect(balance(board)).toBe(9);
  expect(balance("SP-CORE-01")).toBe(0);
  expect(boards(next)).toMatchObject({required: 12, earlier: 0, shortage: 3});
  expect(free()).toBe("0");
  recordSampleMovement(client, {
    tenant: slug, company: code, plant, part: board, name: "Mainboard", unit: "ea",
    location: "WH-MAIN", lot: "LOT-3", receipt: "PO-3", price: "30",
    difference: "3", currency: "USD", reason: "Cover second build",
  });
  finishBuild(client, slug, next, new Set([board]));
  expect(balance(board)).toBe(0);
  expect(balance(variant)).toBe(6);
  expect(balance(sku)).toBe(6);
});
