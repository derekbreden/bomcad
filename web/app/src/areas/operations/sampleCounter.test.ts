import { QueryClient } from "@tanstack/react-query";
import { afterEach, expect, it, vi } from "vitest";
import { loadBrowserRecords } from "../../data/browserRecords";
import { todayIsoDate } from "../../lib/format";
import { sampleCompanies } from "../../lib/studios";
import type { LedgerMovementsResponse, SalesOrderDiagnosticsResponse, SalesOrderRecord } from "../../types/domain";
import { recordSampleMovement } from "./InventorySample";
import { releaseSampleHold, saveSampleOrder } from "./SalesSampleOrders";
import { orderCheckout } from "./counterCheckout";
import { sampleMargin, type SampleDelivery } from "./sampleMargin";
import { pickupAtCounter, printShopReceipt, sellAtCounter, shopReceipts } from "./sampleCounter";
import type { SaleRequest } from "../../types/counter";
import * as paper from "../books/components/booksExportUtils";

const { slug, code } = sampleCompanies.smb_general;
const light = { partId: "FF-R", name: "Firefly USB rear light", unit: "ea" };
const sale: SaleRequest = {
  company: code, date: todayIsoDate(), currency: "USD", part_id: light.partId,
  quantity: "1", unit_price: "24.00", receipt_id: "RCPT-381", tax_rate: "0",
  amount_paid: "24.00", plant: "US01-01", storage_location: "Lights", payment: "cash",
};
function store() {
  const client = new QueryClient();
  loadBrowserRecords(client);
  const moves = () => client.getQueryData<LedgerMovementsResponse>(["ledger-movements", slug, ""])!.movements;
  return { client, moves };
}

afterEach(() => vi.restoreAllMocks());

it("keeps one paid receipt, the exact stock issue and the extra stock on its own shelf", () => {
  const { client, moves } = store();
  recordSampleMovement(client, {
    tenant: slug, company: code, location: "Workshop", part: light.partId, name: light.name,
    plant: sale.plant, receipt: "PO-5", reason: "Delivery", price: "12.00", unit: light.unit, lot: "B",
    currency: "USD", difference: "3",
  });
  const order = { ...sale, storage_location: "Workshop", lot_id: "B" };
  const receipt = sellAtCounter(client, slug, light, order);
  expect(sellAtCounter(client, slug, light, order)).toEqual(receipt);
  expect(() => sellAtCounter(client, slug, light, { ...order, payment: "card" })).toThrow(/different sale/);
  expect(shopReceipts(client, slug)).toEqual([receipt]);
  expect(shopReceipts(client, sampleCompanies.enterprise_mfg.slug)).toEqual([]);
  expect(receipt.counter_sale.total_cost).toBe("12.00");
  expect(moves().filter(m => m.reference === sale.receipt_id)).toEqual([expect.objectContaining({
    id: receipt.counter_sale.stock_event_id, qty: "-1", sloc: "Workshop", lot_id: "B", total_value: "12.00",
    counter_receipt: { id: sale.receipt_id, date: sale.date }, order_id: undefined,
  })]);
  expect(() => sellAtCounter(client, slug, light, { ...order, receipt_id: "RCPT-382", quantity: "3", amount_paid: "72.00" })).toThrow();
  expect(shopReceipts(client, slug)).toHaveLength(1);
  expect(sellAtCounter(client, slug, light, { ...sale, receipt_id: "RCPT-383", quantity: "4", amount_paid: "96.00" })
    .counter_sale.total_cost).toBe("45.00");
});

it("omits prices, tax, payment and internal cost from the gift receipt", () => {
  const { client } = store();
  const print = vi.spyOn(paper, "printLedgerTable").mockReturnValue(true);
  const receipt = sellAtCounter(client, slug, light, { ...sale, tax_rate: "7.5", amount_paid: "25.80", payment: "card" });
  printShopReceipt(receipt, false);
  printShopReceipt(receipt, true);
  expect(print.mock.calls[0][0].rows.at(-1)).toEqual(["Paid by card", "", "", "$25.80"]);
  expect(print.mock.calls[1][0]).toMatchObject({ rows: [[light.name, "1"]], subtitle: expect.stringContaining(receipt.invoice_id) });
  expect(JSON.stringify(print.mock.calls[1][0])).not.toMatch(/\$|tax|card|11\.25|24\.00|25\.80/i);
});

it("keeps the cash handed over and change off the gift copy and out of sales totals", () => {
  const { client } = store();
  const print = vi.spyOn(paper, "printLedgerTable").mockReturnValue(true);
  expect(() => sellAtCounter(client, slug, light, { ...sale, cash_tendered: "23.99" })).toThrow();
  const receipt = sellAtCounter(client, slug, light, { ...sale, cash_tendered: "50.00" });
  expect(receipt.amount_paid).toBe("24.00");
  expect(() => sellAtCounter(client, slug, light, { ...sale, cash_tendered: "40" })).toThrow();
  printShopReceipt(receipt, false);
  printShopReceipt(receipt, true);
  expect(print.mock.calls[0][0].rows.slice(-2)).toEqual([
    ["Cash received", "", "", "$50.00"], ["Change", "", "", "$26.00"],
  ]);
  expect(print.mock.calls[1][0].rows).toEqual([[light.name, "1"]]);
});

it("refuses a mismatched amount or tenant without consuming inventory", () => {
  const { client, moves } = store();
  const original = moves();
  expect(() => sellAtCounter(client, slug, light, { ...sale, amount_paid: "0.00" })).toThrow();
  expect(() => sellAtCounter(client, "other", light, sale)).toThrow();
  expect(moves()).toEqual(original);
  expect(shopReceipts(client, slug)).toEqual([]);
});

it("never sends the cash register screen to the gift printer if the receipt cannot open", () => {
  const { client } = store();
  const receipt = sellAtCounter(client, slug, light, sale);
  const screen = vi.spyOn(window, "print").mockImplementation(() => {});
  vi.spyOn(HTMLIFrameElement.prototype, "contentWindow", "get").mockReturnValue(null);
  vi.spyOn(window, "open").mockReturnValue(null);
  expect(printShopReceipt(receipt, true)).toBe(false);
  expect(screen).not.toHaveBeenCalled();
});

it("collects a held item once at its agreed price and carries the same receipt into the order margin", () => {
  const { client, moves } = store();
  const id = "SO-NELL";
  client.setQueryData(["master-customers-cpq", slug], {
    items: [{ data: { id: "Nell", name: "Nell", tax_exempt: true, exemption_cert_no: "EX-5" } }],
  });
  saveSampleOrder(client, slug, {
    id, company: code, plant_id: sale.plant, customer_id: "Nell", order_date: sale.date, currency: "USD", status: "confirmed",
    lines: [{ line_no: 10, item_id: light.partId, description: light.name, unit: light.unit, qty_ordered: "4", unit_price: "22" }],
  });
  const query = () => client.getQueryData<SalesOrderDiagnosticsResponse>(["sales-order-diagnostics", slug, id, code])!;
  expect(query().customer.tax_exempt).toBe(true);
  expect(query().pickup).toMatchObject({ order_version: 1, shelves: [{ storage_location: "Lights", available: "4" }] });
  const request = { ...sale, customer_id: "Nell", quantity: "4", unit_price: "22", amount_paid: "88.00",
    confirmed: true as const, order_version: 1, line_no: 10 };
  expect(() => sellAtCounter(client, slug, light, sale)).toThrow(/order/);
  expect(() => pickupAtCounter(client, slug, id, { ...request, customer_id: "Tess" })).toThrow(/customer/);
  expect(() => pickupAtCounter(client, slug, id, { ...request, unit_price: "24", amount_paid: "96.00" })).toThrow(/price/);
  expect(() => pickupAtCounter(client, slug, id, { ...request, order_version: 2 })).toThrow();
  expect(() => pickupAtCounter(client, slug, id, { ...request, tax_rate: "5", amount_paid: "92.40" })).toThrow(/tax exempt/);
  expect(shopReceipts(client, slug)).toHaveLength(0);
  const receipt = pickupAtCounter(client, slug, id, request);
  expect(receipt).toMatchObject({ customer_name: "Nell", amount_paid: "88.00", counter_sale: { pickup: { order_id: id } } });
  expect(pickupAtCounter(client, slug, id, request)).toEqual(receipt);
  expect(() => pickupAtCounter(client, slug, id, { ...request, receipt_id: "RCPT-NEW" })).toThrow();
  expect(moves().filter(m => m.reference === id)).toMatchObject([{ qty: "-4", id: receipt.counter_sale.stock_event_id }]);
  expect(query().pickup).toBeUndefined();
  expect(query().order.status).toBe("shipped");
  const deliveries = client.getQueryData<SampleDelivery[]>(["sample-deliveries", slug, code, id])!;
  const margin = sampleMargin(query().order, deliveries, []);
  expect(margin).toMatchObject({ invoiced: "88", contribution: "43", goods_cost: "45", lines: [{ unbilled: "0" }] });
  expect(margin.entries).toContainEqual(expect.objectContaining({ kind: "invoice", reference: receipt.invoice_id }));
});

it("releases a trial hold without taking payment, and never revives a cancelled pickup", () => {
  const { client, moves } = store();
  const initial = moves();
  const order: SalesOrderRecord = {
    id: "SO-HELD", company: code, plant_id: sale.plant, customer_id: "Nell", order_date: sale.date,
    requested_date: todayIsoDate(4), currency: sale.currency, status: "confirmed", payment_terms_days: 0,
    lines: [{ line_no: 1, item_id: light.partId, description: light.name, unit: light.unit, qty_ordered: "4",
      unit_price: "24", configuration_json: { pickup_hold: { tax_rate: "7.5" } } }],
  };
  saveSampleOrder(client, slug, order);
  const query = () => client.getQueryData<SalesOrderDiagnosticsResponse>(
    ["sales-order-diagnostics", slug, order.id, code])!;
  expect(orderCheckout(slug, code, undefined, order.id, query(), true).offer?.taxRate).toBe("7.5");
  expect(() => sellAtCounter(client, slug, light, sale)).toThrow(/order/);
  releaseSampleHold(client, slug, order);
  expect(query().order.status).toBe("cancelled");
  expect(orderCheckout(slug, code, undefined, order.id, query(), true).offer).toBeUndefined();
  expect(moves()).toEqual(initial);
  expect(shopReceipts(client, slug)).toHaveLength(0);
  expect(() => pickupAtCounter(client, slug, order.id, { ...sale, customer_id: "Nell", quantity: "4",
    amount_paid: "96", order_version: 1, line_no: 1, confirmed: true })).toThrow();
  expect(sellAtCounter(client, slug, light, sale).invoice_id).toBe(sale.receipt_id);
});
