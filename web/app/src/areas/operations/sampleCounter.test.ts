import { QueryClient } from "@tanstack/react-query";
import { afterEach, expect, it, vi } from "vitest";
import { loadBrowserRecords } from "../../data/browserRecords";
import { todayIsoDate } from "../../lib/format";
import { sampleCompanies } from "../../lib/studios";
import type { LedgerMovementsResponse, SalesOrderDiagnosticsResponse, SalesOrderRecord } from "../../types/domain";
import { recordSampleMovement, type SampleLedger } from "./InventorySample";
import { shipSampleOrder } from "./SampleShipment";
import { afterReturns, counterDays } from "../books/counterDays";
import { extractLiveInvoices } from "../books/MoneyInView";
import { changeSampleHold, saveSampleOrder } from "./SalesSampleOrders";
import { orderCheckout } from "./counterCheckout";
import { sampleMargin, type SampleDelivery } from "./sampleMargin";
import {
  pickupAtCounter, printShopCredit, printShopReceipt, returnToShop, sellAtCounter, sellBasket, shopInvoices, shopReceipts,
} from "./sampleCounter";
import type { BasketRequest, SaleRequest } from "../../types/counter";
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
  expect(print.mock.calls[1][0]).toMatchObject({
    rows: [[light.name + " · FF-R", "1"]], subtitle: expect.stringContaining(receipt.invoice_id),
  });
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
  expect(print.mock.calls[1][0].rows).toEqual([[light.name + " · FF-R", "1"]]);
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
  expect(() => shipSampleOrder(client, slug, code, order.id)).toThrow(/pickup/);
  const change = { expected_version: 1, requested_date: todayIsoDate(5), staff_note: "Wrap in blue paper." };
  changeSampleHold(client, slug, order, change);
  expect(query().order.requested_date).toBe(change.requested_date);
  expect(query().order.lines[0].configuration_json?.pickup_hold).toEqual({ tax_rate: "7.5", staff_note: change.staff_note });
  expect(query().pickup?.order_version).toBe(2);
  expect(() => changeSampleHold(client, slug, order, { ...change, staff_note: "" })).toThrow(/changed/);
  expect(() => sellAtCounter(client, slug, light, sale)).toThrow(/order/);
  expect(moves()).toEqual(initial);
  changeSampleHold(client, slug, order, "release");
  expect(() => changeSampleHold(client, slug, order, { ...change, expected_version: 3 })).toThrow(/collected/);
  expect(query().order.status).toBe("cancelled");
  expect(orderCheckout(slug, code, undefined, order.id, query(), true).offer).toBeUndefined();
  expect(moves()).toEqual(initial);
  expect(shopReceipts(client, slug)).toHaveLength(0);
  expect(() => pickupAtCounter(client, slug, order.id, { ...sale, customer_id: "Nell", quantity: "4",
    amount_paid: "96", order_version: 1, line_no: 1, confirmed: true })).toThrow();
  expect(sellAtCounter(client, slug, light, sale).invoice_id).toBe(sale.receipt_id);
});

const tube = { partId: "TUBE-700", name: "700c tube · Presta valve", unit: "ea" };
const buyer = { customer_id: "NELL", customer_name: "Nell West" };
const first = { part_id: light.partId, storage_location: sale.storage_location, quantity: "1", unit_price: "24" };
const second = { part_id: tube.partId, storage_location: "Tires", quantity: "2", unit_price: "12.45" };
const basket: BasketRequest = {
  company: code, date: sale.date, plant: sale.plant, receipt_id: "RC-10", currency: "USD", payment: "card",
  tax_rate: "8.25", amount_paid: "78.91", lines: [first, second, first],
};
const returned = {
  ...buyer, company: code, date: sale.date, source_receipt_id: basket.receipt_id, credit_id: "CM-1",
  source_receipt_line: 2, amount: "12.45", tax_amount: "1.02",
  rma_restock: { part_id: tube.partId, quantity: "1", destination: "fg" },
};
const days = (client: QueryClient) => counterDays(extractLiveInvoices(shopInvoices(client, slug))!);
const shelf = (client: QueryClient) => client.getQueryData<SampleLedger>(["ledger-stock", slug])!;

it("prints a measured cut and its lot on both copies and restores only the length returned", () => {
  const { client } = store();
  const print = vi.spyOn(paper, "printLedgerTable").mockReturnValue(true);
  const cable = { partId: "CAB", name: "Brake cable", unit: "m" };
  recordSampleMovement(client, {
    tenant: slug, company: code, location: "Workshop", part: cable.partId, name: cable.name,
    plant: sale.plant, reason: "Count", price: "4", unit: cable.unit, lot: "B", currency: "USD", difference: "3",
    newItem: { id: cable.partId, sku: cable.partId, name: cable.name, base_unit: cable.unit, company: code,
      kind: "purchased", standard_unit_cost_6dp: "4", default_sell_price: "10" },
  });
  const cut = { part_id: cable.partId, storage_location: "Workshop", lot_id: "B", quantity: "1.250000", unit_price: "10" };
  const receipt = sellBasket(client, slug, [light, cable], {
    ...basket, tax_rate: "0", amount_paid: "36.50", lines: [first, cut],
  });
  printShopReceipt(receipt, true);
  printShopReceipt(receipt, false);
  expect(print.mock.calls[0][0].rows[1]).toEqual(["Brake cable · CAB · Lot B", "1.25 m"]);
  expect(print.mock.calls[1][0].rows[1]).toEqual(["Brake cable · CAB · Lot B", "1.25 m", "$10.00", "$12.50"]);
  const memo = returnToShop(client, slug, {
    ...returned, amount: "2.50", tax_amount: "0", rma_restock: { part_id: cable.partId, quantity: "0.25", destination: "fg" },
  });
  printShopCredit(memo);
  expect(print.mock.calls[2][0].rows[0]).toEqual([expect.stringContaining("Brake cable"), "0.25 m", "$2.50"]);
  expect(shelf(client).positions.find(row => row.part_id === cable.partId)).toMatchObject({
    on_hand: "2", base_unit: "m", lot_id: "B",
  });
});

it("restores a cut even if the first return's share of inventory cost rounds to zero", () => {
  const { client } = store();
  const cord = { partId: "CORD", name: "Silk cord", unit: "yd" };
  recordSampleMovement(client, {
    tenant: slug, company: code, location: "Bins", part: cord.partId, name: cord.name,
    plant: sale.plant, reason: "Count", price: "0.01", unit: cord.unit, lot: "", currency: "USD", difference: "3",
    newItem: { id: cord.partId, sku: cord.partId, name: cord.name, base_unit: cord.unit, company: code,
      kind: "purchased", standard_unit_cost_6dp: "0.01", default_sell_price: "12.75" },
  });
  const cut = { part_id: cord.partId, storage_location: "Bins", quantity: "1.5", unit_price: "12.75" };
  sellBasket(client, slug, [light, cord], { ...basket, tax_rate: "0", amount_paid: "43.12", lines: [first, cut] });
  for (const [quantity, amount, on_hand, total_value] of [["0.125", "1.59", "1.625", "0.01"], ["1.375", "17.53", "3", "0.03"]]) {
    const memo = returnToShop(client, slug, {
      ...returned, credit_id: "CM-" + amount.replace(".", ""), amount, tax_amount: "0",
      rma_restock: { part_id: cord.partId, quantity, destination: "fg" },
    });
    expect(memo).toMatchObject({ returned_unit: "yd", lines: [{ unit_price: "12.75", quantity }] });
    expect(shelf(client).positions.find(row => row.part_id === cord.partId)).toMatchObject({ on_hand, total_value });
  }
});

it("keeps each shelf issue and rounded return on its receipt line, including repeated items", () => {
  const { client, moves } = store();
  const print = vi.spyOn(paper, "printLedgerTable").mockReturnValue(true);
  const items = [light, tube, light];
  const receipt = sellBasket(client, slug, items, basket);
  expect(sellBasket(client, slug, items, basket)).toEqual(receipt);
  expect(receipt).toMatchObject({ grand_total: "78.91", tax_amount: "6.01", subtotal: "72.90", amount_paid: "78.91" });
  expect(receipt.counter_sale).not.toHaveProperty("part_id");
  const issues = moves().filter(m => m.counter_receipt?.id === basket.receipt_id).reverse();
  expect(issues.map(m => [m.part_id, m.qty, m.date])).toEqual([
    [light.partId, "-1", sale.date], [tube.partId, "-2", sale.date], [light.partId, "-1", sale.date],
  ]);
  expect(receipt.counter_sale).toMatchObject({ total_cost: "30.00", items: [
    { stock_event_id: issues[0].id, part_id: light.partId, tax_amount: "1.98" },
    { stock_event_id: issues[1].id, part_id: tube.partId, tax_amount: "2.05", total_cost: "7.50" },
    { stock_event_id: issues[2].id, part_id: light.partId, tax_amount: "1.98" },
  ] });
  printShopReceipt(receipt, true);
  printShopReceipt(receipt, false);
  expect(print.mock.calls[0][0].rows).toEqual([
    [light.name + " · Line 1 · FF-R", "1"], [tube.name + " · TUBE-700", "2"], [light.name + " · Line 3 · FF-R", "1"],
  ]);
  expect(print.mock.calls[1][0].rows).toContainEqual([tube.name + " · TUBE-700", "2", "$12.45", "$24.90"]);
  expect(() => sellBasket(client, slug, [tube, light, light], { ...basket, lines: [second, first, first] })).toThrow(/different sale/);
  const snapshot = moves();
  for (const bad of [
    { source_receipt_line: undefined }, { source_receipt_line: 1 }, { source_receipt_line: 4 }, { tax_amount: "1.03" },
    { rma_restock: { ...returned.rma_restock, destination: "scrap" } }, { date: todayIsoDate(-1) },
    { customer_name: "Walk-in" }, { credit_id: basket.receipt_id }, { company: "US02" },
  ]) expect(() => returnToShop(client, slug, { ...returned, ...bad })).toThrow();
  expect(moves()).toBe(snapshot);
  const memo = returnToShop(client, slug, returned);
  expect(returnToShop(client, slug, returned)).toEqual(memo);
  expect(memo).toMatchObject({ status: "credit_open", grand_total: "-13.47", tax_amount: "-1.02", open_amount: "-13.47" });
  const hold = { ...returned, tax_amount: "1.03", rma_restock: { ...returned.rma_restock, destination: "quarantine" } };
  expect(() => returnToShop(client, slug, hold)).toThrow(/credit number/);
  const other = returnToShop(client, slug, { ...hold, credit_id: "CM-2" });
  expect(other.open_amount).toBe("-13.48");
  expect(() => returnToShop(client, slug, { ...hold, credit_id: "CM-3" })).toThrow();
  const tubes = shelf(client).positions.filter(p => p.part_id === tube.partId);
  expect(tubes).toMatchObject([
    { on_hand: "11", available: "11", bucket: { kind: "unrestricted" } },
    { on_hand: "1", available: "0", total_value: "3.75", bucket: { kind: "quarantine" } },
  ]);
  expect(Number(shelf(client).total_value) - Number(shelf(client).unrestricted_value)).toBeCloseTo(3.75);
  expect(moves().slice(0, 2)).toMatchObject(["CM-2", "CM-1"].map(reference => ({
    reference, sloc: "Tires", sap_code: "651",
    counter_receipt: { id: basket.receipt_id, date: sale.date },
  })));
  expect(shopReceipts(client, slug)[0].counter_sale.returns?.map(r => r.line_no)).toEqual([2, 2]);
  expect(days(client)[0]).toMatchObject({ card: 7891n, cash: 0n, credit: 2695n, taxReturned: 205n, unresolved: [] });
  expect(afterReturns(days(client)[0])).toMatchObject({ total: 5196n, beforeTax: 4800n });
  expect(() => sellAtCounter(client, slug, tube, { ...sale, ...second, quantity: "12", amount_paid: "149.40" })).toThrow();
  expect(() => returnToShop(client, slug, { ...returned, source_receipt_line: 3, credit_id: "CM-4",
    amount: "24", tax_amount: "1.98", rma_restock: { ...returned.rma_restock, part_id: light.partId },
  })).not.toThrow();
  expect(shopReceipts(client, slug)[0].counter_sale.returns?.at(-1)?.line_no).toBe(3);
});

function exchange(client: QueryClient) {
  sellAtCounter(client, slug, light, { ...sale, tax_rate: "8.25", amount_paid: "25.98" });
  const request = { ...returned, source_receipt_id: sale.receipt_id, source_receipt_line: undefined,
    amount: "24", tax_amount: "1.98", rma_restock: { ...returned.rma_restock, part_id: light.partId } };
  const memo = returnToShop(client, slug, request);
  const credit = { ...buyer, available: "25.98", amount: "12.45", credit_id: memo.invoice_id };
  return { request, credit };
}

it("spends a returned light on a tube and keeps the exact change on the next split purchase", () => {
  const { client, moves } = store();
  const print = vi.spyOn(paper, "printLedgerTable").mockReturnValue(true);
  const { request, credit } = exchange(client);
  const replacement: SaleRequest = { ...sale, ...second, quantity: "1", receipt_id: "TUBE-1",
    amount_paid: "12.45", payment: "credit", credit };
  const before = moves();
  for (const bad of [
    { credit: { ...credit, customer_id: "OTHER" } }, { credit: { ...credit, customer_name: "Ada" } },
    { credit: { ...credit, available: "24" } }, { credit: { ...credit, amount: "12.46" } },
    { date: todayIsoDate(-1) }, { payment: "card" as const }, { cash_tendered: "1" }, { receipt_id: credit.credit_id },
  ]) expect(() => sellAtCounter(client, slug, tube, { ...replacement, ...bad })).toThrow();
  expect(moves()).toBe(before);
  const paid = sellAtCounter(client, slug, tube, replacement);
  expect(paid).toMatchObject({ ...buyer, amount_paid: "0.00", amount_credited: "12.45", grand_total: "12.45" });
  expect(returnToShop(client, slug, request)).toMatchObject({ status: "credit_open", open_amount: "-13.53" });
  expect(sellAtCounter(client, slug, tube, replacement)).toEqual(paid);
  expect(() => sellAtCounter(client, slug, tube, { ...replacement, receipt_id: "STALE" })).toThrow(/credit/);
  const split = { ...sale, credit: { ...credit, available: "13.53", amount: "13.53" }, receipt_id: "SPLIT", cash_tendered: "20" };
  expect(() => sellAtCounter(client, slug, light, { ...split, cash_tendered: "10" })).toThrow(/cash/);
  const later = sellAtCounter(client, slug, light, split);
  expect(later).toMatchObject({ amount_paid: "10.47", amount_credited: "13.53", grand_total: "24.00" });
  expect(sellAtCounter(client, slug, light, split)).toEqual(later);
  expect(sellAtCounter(client, slug, tube, replacement)).toEqual(paid);
  expect(() => sellAtCounter(client, slug, light, { ...split, receipt_id: "SPENT" })).toThrow();
  const memo = returnToShop(client, slug, request);
  expect(memo).toMatchObject({ status: "applied", open_amount: "0.00" });
  expect(shopInvoices(client, slug)).toHaveLength(4);
  expect(shopReceipts(client, slug)).toHaveLength(3);
  expect(days(client)[0]).toMatchObject({ cash: 3645n, card: 0n, credit: 2598n, creditUsed: 2598n, unresolved: [] });
  expect(afterReturns(days(client)[0])).toMatchObject({ total: 3645n, tax: 0n });
  printShopReceipt(paid, false);
  printShopReceipt(later, false);
  printShopReceipt(later, true);
  printShopCredit(memo);
  expect(print.mock.calls[0][0].rows).toContainEqual(["Credit left", "", "", "$13.53"]);
  expect(JSON.stringify(print.mock.calls[0][0])).not.toMatch(/by card|by cash/i);
  expect(print.mock.calls[1][0].rows.slice(-3)).toEqual([
    ["Paid by cash", "", "", "$10.47"], ["Cash received", "", "", "$20.00"], ["Change", "", "", "$9.53"],
  ]);
  expect(JSON.stringify(print.mock.calls[2][0])).not.toMatch(/\$|credit|Nell|CM-1|cash|tax/i);
  expect(print.mock.calls[3][0].rows.at(-1)).toEqual(["Credit left", "", "$0.00"]);
  const next = { ...returned, source_receipt_id: paid.invoice_id, source_receipt_line: 1, credit_id: "CM-3", tax_amount: "0" };
  expect(() => returnToShop(client, slug, { ...next, customer_id: "OTHER" })).toThrow();
  expect(returnToShop(client, slug, next)).toMatchObject({ ...buyer, open_amount: "-12.45" });
});

it("rechecks every repeated pick against current stock and commitments before using credit", () => {
  const { client, moves } = store();
  const { credit } = exchange(client);
  const entry: BasketRequest = {
    ...basket, lines: [{ ...first, quantity: "2" }, { ...first, quantity: "2" }], tax_rate: "0",
    amount_paid: "96", credit: { ...credit, amount: credit.available },
  };
  saveSampleOrder(client, slug, {
    id: "SO-MAE", company: code, plant_id: sale.plant, customer_id: "MAE", order_date: sale.date, currency: "USD",
    status: "confirmed", lines: [{ line_no: 1, item_id: light.partId, description: light.name, unit: "ea",
      qty_ordered: "1", unit_price: "24" }],
  });
  const before = { moves: moves(), ledger: shelf(client), invoices: shopInvoices(client, slug) };
  expect(() => sellBasket(client, slug, [light, light], entry)).toThrow(/order/);
  expect(() => sellBasket(client, slug, [light, light], {
    ...entry, lines: [first, { ...first, storage_location: "Other" }], amount_paid: "48",
  })).toThrow(/location/);
  expect(moves()).toBe(before.moves);
  expect(shelf(client)).toBe(before.ledger);
  expect(shopInvoices(client, slug)).toBe(before.invoices);
  const active = { ...entry, lines: [first, entry.lines[1]], amount_paid: "72" };
  const ok = sellBasket(client, slug, [light, light], active);
  expect(ok.amount_paid).toBe("46.02");
  expect(sellBasket(client, slug, [light, light], active)).toEqual(ok);
  expect(() => sellAtCounter(client, slug, light, { ...sale, receipt_id: "STALE" })).toThrow(/order/);
  expect(days(client)[0]).toMatchObject({ cash: 2598n, card: 4602n, creditUsed: 2598n, unresolved: [] });
});

it("ties a credit-paid pickup and its return to one customer, receipt and order margin", () => {
  const { client, moves } = store();
  const { credit } = exchange(client);
  const order: SalesOrderRecord = {
    id: "SO-NELL", company: code, plant_id: sale.plant, customer_id: buyer.customer_id, order_date: sale.date,
    requested_date: sale.date, currency: sale.currency, status: "confirmed", payment_terms_days: 0,
    lines: [{ line_no: 1, item_id: tube.partId, description: tube.name, unit: "ea", qty_ordered: "1",
      unit_price: "12.45", configuration_json: { pickup_hold: { staff_note: "Fit the valve." } } }],
  };
  client.setQueryData(["master-customers-cpq", slug], { items: [{ data: { id: buyer.customer_id, name: buyer.customer_name } }] });
  saveSampleOrder(client, slug, order);
  const pickup = { ...sale, ...second, quantity: "1", customer_id: buyer.customer_id, line_no: 1, order_version: 1,
    receipt_id: "PICKUP", amount_paid: "12.45", confirmed: true as const, payment: "credit" as const, credit };
  expect(() => pickupAtCounter(client, slug, order.id, { ...pickup, customer_id: "OTHER" })).toThrow();
  const paid = pickupAtCounter(client, slug, order.id, pickup);
  expect(pickupAtCounter(client, slug, order.id, pickup)).toEqual(paid);
  expect(JSON.stringify(paid)).not.toContain("Fit the valve.");
  expect(moves()[0]).toMatchObject({ qty: "-1", counter_receipt: { id: "PICKUP", order_id: order.id, date: sale.date } });
  const margin = () => sampleMargin(client.getQueryData<SalesOrderDiagnosticsResponse>(
    ["sales-order-diagnostics", slug, order.id, code])!.order,
    client.getQueryData<SampleDelivery[]>(["sample-deliveries", slug, code, order.id])!, []);
  expect(margin()).toMatchObject({ invoiced: "12.45", credits: "0", goods_cost: "3.75" });
  expect(margin().entries.some(row => row.kind === "receipt")).toBe(false);
  const back = { ...returned, source_receipt_id: "PICKUP", credit_id: "CM-PICKUP", source_receipt_line: 1, tax_amount: "0" };
  expect(() => returnToShop(client, slug, { ...back, customer_id: "OTHER" })).toThrow(/Nell/);
  returnToShop(client, slug, back);
  returnToShop(client, slug, back);
  expect(margin()).toMatchObject({ credits: "12.45", return_cost_change: "-3.75", contribution: "0" });
  expect(margin().entries.filter(row => row.kind === "credit")).toHaveLength(1);
  expect(moves().filter(row => row.reference === back.credit_id)).toHaveLength(1);
  expect(days(client)[0]).toMatchObject({ cash: 2598n, card: 0n, creditUsed: 1245n, credit: 3843n, unresolved: [] });
});
