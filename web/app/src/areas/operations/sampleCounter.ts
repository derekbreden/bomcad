import { countedUnit } from "../../lib/stockUnits";
import type { QueryClient } from "@tanstack/react-query";
import { sampleCompanies } from "../../lib/studios";
import { formatMoney, formatShortDate, validDate } from "../../lib/format";
import type { LedgerMovementsResponse, SalesOrderDiagnosticsResponse } from "../../types/domain";
import type { BasketRequest, CounterItemLine, PickupRequest, Receipt, ReceiptLine, SaleRequest } from "../../types/counter";
import { printLedgerTable } from "../books/components/booksExportUtils";
import { basketTotals, cashChange, decimal, moneyString, returnAmounts } from "../books/receiptAmounts";
import { itemQuantity, receiptItems } from "../books/receiptItems";
import { shipSampleOrder } from "./SampleShipment";
import { recordSampleMovement, sampleIssue } from "./InventorySample";
import { refreshSampleSupply } from "./SalesSampleOrders";
import type { SampleDelivery } from "./sampleMargin";

interface Activity { date: string; kind: "applied_to" | "credit" | "payment"; reference: string; amount: string }

export type ShopReceipt = Receipt & {
  status: "paid"; due_date: string; customer_id: string; open_amount: string; activity: Activity[];
};

interface ShopReturn {
  company: string;
  source_receipt_id: string;
  source_receipt_line?: number;
  credit_id: string;
  date: string;
  customer_id: string;
  customer_name: string;
  amount: string;
  tax_amount: string;
  rma_restock: { part_id: string; quantity: string; destination: string };
}

export interface ShopCredit {
  status: "credit_open" | "applied";
  invoice_id: string;
  date: string;
  due_date: string;
  currency: string;
  customer_id: string;
  customer_name: string;
  source_receipt_id: string;
  source_receipt_line: number;
  returned_unit: string;
  destination: string;
  grand_total: string;
  subtotal: string;
  tax_amount: string;
  open_amount: string;
  lines: [ReceiptLine];
  activity: Activity[];
}

type Invoice = ShopReceipt | ShopCredit;
type CounterItem = { name: string; partId: string; unit: string };
type Pickup = { orderId: string; request: PickupRequest; name: string };
const key = (tenant: string) => ["counter-receipts", tenant];

export function shopInvoices(client: QueryClient, tenant: string) {
  return client.getQueryData<Invoice[]>(key(tenant)) ?? [];
}

export function shopReceipts(client: QueryClient, tenant: string) {
  return shopInvoices(client, tenant).filter((row): row is ShopReceipt => row.status === "paid");
}

function record(client: QueryClient, tenant: string, invoices: Invoice[]) {
  client.setQueryDefaults(key(tenant), { gcTime: Infinity });
  client.setQueryData(key(tenant), invoices);
}

function checkDocument(tenant: string, company: string, id: string, date: string) {
  const shop = sampleCompanies.smb_general;
  if (tenant !== shop.slug || company !== shop.code || !/^[a-zA-Z0-9-]{1,48}$/.test(id) || !validDate(date)) {
    throw new Error("Check the shop, document number and date.");
  }
}

function stockLine(receipt: Receipt, index: number): CounterItemLine {
  const sale = receipt.counter_sale;
  if (sale.items) return sale.items[index];
  return { ...sale, subtotal: receipt.subtotal, tax_amount: receipt.tax_amount };
}

function sameSale(previous: ShopReceipt, sale: BasketRequest, pickup?: Pickup) {
  const saved = previous.counter_sale;
  const credit = saved.credit;
  return saved.pickup?.order_id === pickup?.orderId && saved.pickup?.order_version === pickup?.request.order_version &&
    saved.pickup?.line_no === pickup?.request.line_no && (!pickup || previous.customer_id === pickup.request.customer_id) &&
    previous.date === sale.date && saved.payment === sale.payment && saved.plant === sale.plant &&
    decimal(saved.tax_rate, 4) === decimal(sale.tax_rate, 4) && Number(previous.grand_total) === Number(sale.amount_paid) &&
    Number(saved.cash_tendered ?? -1) === Number(sale.cash_tendered ?? -1) &&
    Number(saved.cash_amount ?? -1) === Number(sale.cash_amount ?? -1) &&
    Number(saved.card_amount ?? -1) === Number(sale.card_amount ?? -1) &&
    credit?.credit_id === sale.credit?.credit_id && credit?.customer_id === sale.credit?.customer_id &&
    credit?.customer_name === sale.credit?.customer_name && credit?.amount === sale.credit?.amount &&
    credit?.available === sale.credit?.available && sale.lines.length === previous.lines.length &&
    sale.lines.every((line, i) => {
      const picked = stockLine(previous, i);
      const sold = previous.lines[i];
      return decimal(sold.quantity, 6) === decimal(line.quantity, 6) && decimal(sold.unit_price, 2) === decimal(line.unit_price, 2) &&
        picked.part_id === line.part_id && picked.storage_location === line.storage_location &&
        picked.lot_id === line.lot_id && picked.serial_no === line.serial_no;
    });
}

function payment(invoices: Invoice[], sale: BasketRequest, pickup?: Pickup) {
  const { credit, cash_tendered: cash, date, receipt_id: reference } = sale;
  const total = decimal(sale.amount_paid, 2);
  if (!total) throw new Error("Check the total for this receipt.");
  let due = total;
  let updated = invoices;
  const activity: Activity[] = [];
  if (credit) {
    const memo = invoices.find(row => row.invoice_id === credit.credit_id);
    const amount = decimal(credit.amount, 2);
    const balance = memo?.status === "credit_open" && memo.open_amount.startsWith("-") && decimal(memo.open_amount.slice(1), 2);
    if (!memo || memo.status !== "credit_open" || !balance || decimal(credit.available, 2) !== balance ||
        memo.currency !== sale.currency || date < memo.date || !amount || amount > balance || amount > total ||
        memo.customer_id !== credit.customer_id || memo.customer_name !== credit.customer_name ||
        (pickup && (pickup.request.customer_id !== memo.customer_id || pickup.name !== memo.customer_name))) {
      throw new Error("Check the customer, date and remaining store credit before selling.");
    }
    due -= amount;
    const applied: ShopCredit = {
      ...memo, status: amount === balance ? "applied" : "credit_open", open_amount: moneyString(amount - balance, 2),
      activity: [...memo.activity, { kind: "applied_to", reference, amount: credit.amount, date }],
    };
    updated = invoices.map(row => row === memo ? applied : row);
    activity.push({ kind: "credit", reference: memo.invoice_id, amount: credit.amount, date });
  }
  if (due === 0n ? sale.payment !== "credit" : !["cash", "card", "split"].includes(sale.payment)) {
    throw new Error("Check how the balance will be paid.");
  }
  const paid = moneyString(due, 2);
  if (sale.payment === "split") {
    const cashAmt = sale.cash_amount ? decimal(sale.cash_amount, 2) : null;
    const cardAmt = sale.card_amount ? decimal(sale.card_amount, 2) : null;
    if (!cashAmt || !cardAmt || cashAmt <= 0n || cardAmt <= 0n || cashAmt + cardAmt !== due) {
      throw new Error("Check the cash and card split amounts.");
    }
    if (cash !== undefined && !cashChange(sale.cash_amount!, cash, sale.currency)) {
      throw new Error("Check the cash received.");
    }
    activity.push({ kind: "payment", reference: "Cash", amount: sale.cash_amount!, date });
    activity.push({ kind: "payment", reference: "Card", amount: sale.card_amount!, date });
  } else {
    if (cash !== undefined && (sale.payment !== "cash" || !cashChange(paid, cash, sale.currency))) {
      throw new Error("Check the cash received.");
    }
    if (due) activity.push({ kind: "payment", reference: sale.payment === "cash" ? "Cash" : "Card", amount: paid, date });
  }
  return { paid, updated, activity };
}

export function sellAtCounter(client: QueryClient, tenant: string, item: CounterItem, sale: SaleRequest) {
  return sellBasket(client, tenant, [item], { ...sale, lines: [sale] });
}

export function pickupAtCounter(client: QueryClient, tenant: string, orderId: string, sale: PickupRequest) {
  const info = client.getQueryData<SalesOrderDiagnosticsResponse>(["sales-order-diagnostics", tenant, orderId, sale.company]);
  const line = info?.order.lines.find(l => l.line_no === sale.line_no);
  if (!line || !info || !sale.confirmed || sale.date < info.order.order_date) {
    throw new Error("Reopen this order to check its items and pickup date.");
  }
  const item = { name: line.description, partId: line.item_id, unit: line.unit };
  return completeSale(client, tenant, [item], { ...sale, lines: [sale] }, { orderId, request: sale, name: info.customer.name });
}

export function sellBasket(client: QueryClient, tenant: string, items: CounterItem[], sale: BasketRequest) {
  return completeSale(client, tenant, items, sale);
}

function completeSale(
  client: QueryClient, tenant: string, items: CounterItem[], sale: BasketRequest, pickup?: Pickup,
): ShopReceipt {
  const { company, plant, currency, receipt_id: receiptId, lines, date, credit } = sale;
  checkDocument(tenant, company, receiptId, date);
  const totals = basketTotals(lines, sale.tax_rate, currency);
  if (currency !== "USD" || !totals || decimal(sale.amount_paid, 2) !== decimal(totals.paid, 2) ||
      items.length !== lines.length || lines.some((line, i) => {
        const item = items[i];
        return item.partId !== line.part_id || !item.name.trim() || !line.storage_location ||
          (countedUnit(item.unit) && decimal(line.quantity, 0) === null) || (line.serial_no && Number(line.quantity) !== 1);
      })) throw new Error("Check the item, price and amount received.");
  const invoices = shopInvoices(client, tenant);
  const previous = invoices.find(row => row.invoice_id === receiptId);
  if (previous) {
    if (previous.status === "paid" && sameSale(previous, sale, pickup)) return previous;
    throw new Error("That receipt number belongs to a different sale.");
  }
  const { paid, updated, activity } = payment(invoices, sale, pickup);
  const delivery = pickup && shipSampleOrder(client, tenant, company, pickup.orderId, pickup.request);
  if (!delivery) {
    sampleIssue(client, tenant, company, plant, lines.map((line, i) => ({
      part: line.part_id, unit: items[i].unit, quantity: Number(line.quantity), shelf: { ...line, receipt_id: receiptId, date },
    })), receiptId, "shipment");
  }
  const { movements } = client.getQueryData<LedgerMovementsResponse>(["ledger-movements", tenant, ""])!;
  const picked = lines.map<CounterItemLine>(({ part_id, storage_location, lot_id, serial_no }, i) => {
    const move = movements[lines.length - 1 - i];
    return { part_id, storage_location, lot_id, serial_no, stock_event_id: move.id, unit: move.unit,
      unit_cost: move.unit_cost, total_cost: move.total_value, subtotal: totals.items[i].subtotal, tax_amount: totals.items[i].tax };
  });
  const { subtotal: _, tax_amount: __, ...single } = picked[0];
  const receipt: ShopReceipt = {
    invoice_id: receiptId, date, due_date: date, status: "paid", open_amount: "0.00", activity,
    customer_name: pickup?.name ?? credit?.customer_name ?? "Walk-in",
    customer_id: pickup?.request.customer_id ?? credit?.customer_id ?? "WALK-IN-" + receiptId,
    subtotal: totals.subtotal, tax_amount: totals.tax, grand_total: totals.paid, amount_paid: paid, amount_credited: credit?.amount,
    lines: lines.map(({ part_id, quantity, unit_price }, i) => ({ part_id, quantity, unit_price, description: items[i].name })),
    counter_sale: {
      company, plant, currency, payment: sale.payment, tax_rate: sale.tax_rate, cash_tendered: sale.cash_tendered,
      cash_amount: sale.cash_amount, card_amount: sale.card_amount,
      credit: credit && { ...credit },
      pickup: pickup && delivery ? {
        order_id: pickup.orderId, shipment_id: delivery.id, line_no: pickup.request.line_no,
        order_version: pickup.request.order_version,
      } : undefined,
      ...(picked.length === 1 ? single : {
        items: picked, total_cost: moneyString(picked.reduce((sum, row) => sum + decimal(row.total_cost, 2)!, 0n), 2),
      }),
    },
  };
  record(client, tenant, [receipt, ...updated]);
  if (!delivery) refreshSampleSupply(client, tenant, company);
  return receipt;
}

export function returnToShop(client: QueryClient, tenant: string, request: ShopReturn): ShopCredit {
  const { company, source_receipt_id: receiptId, credit_id: id, date, amount, tax_amount: tax, rma_restock } = request;
  const { part_id: part, quantity, destination } = rma_restock;
  const customerId = request.customer_id.trim();
  const name = request.customer_name.trim();
  checkDocument(tenant, company, id, date);
  const invoices = shopInvoices(client, tenant);
  const receipt = invoices.find(row => row.invoice_id === receiptId);
  if (receipt?.status !== "paid" || receipt.counter_sale.company !== company || date < receipt.date) {
    throw new Error("Choose a paid receipt and a date on or after the sale.");
  }
  const sale = receipt.counter_sale;
  if (!customerId || !name || name.toLowerCase() === "walk-in" ||
      (sale.pickup || sale.credit ? customerId !== receipt.customer_id || name !== receipt.customer_name :
        customerId === receipt.customer_id)) {
    throw new Error(sale.pickup || sale.credit ? "Return the credit to " + receipt.customer_name + "." :
      "Choose the customer receiving this credit.");
  }
  const lineNo = request.source_receipt_line ?? (receipt.lines.length === 1 ? 1 : 0);
  const line = receipt.lines[lineNo - 1];
  if (!line || !Number.isInteger(lineNo) || !["fg", "quarantine"].includes(destination)) {
    throw new Error("Choose the returned item and where it goes.");
  }
  const item = stockLine(receipt, lineNo - 1);
  if (part !== item.part_id || (countedUnit(item.unit) && decimal(quantity, 0) === null) ||
      (item.serial_no && Number(quantity) !== 1)) {
    throw new Error("Check the item and quantity on this receipt.");
  }
  const existing = invoices.find(row => row.invoice_id === id);
  if (existing) {
    if (existing.status !== "paid" && existing.source_receipt_id === receiptId && existing.source_receipt_line === lineNo &&
        existing.customer_id === customerId && existing.customer_name === name && existing.date === date &&
        existing.destination === destination && decimal(existing.lines[0].quantity, 6) === decimal(quantity, 6) &&
        decimal(existing.subtotal.replace(/^-/, ""), 2) === decimal(amount, 2) &&
        decimal(existing.tax_amount.replace(/^-/, ""), 2) === decimal(tax, 2)) return existing;
    throw new Error("That credit number already belongs to another transaction.");
  }
  const returns = sale.returns ?? [];
  const prior = returns.filter(r => (r.line_no ?? 1) === lineNo).map(r => r.quantity);
  const gross = moneyString(decimal(item.subtotal, 2)! + decimal(item.tax_amount, 2)!, 2);
  const share = returnAmounts(line.quantity, prior, quantity, gross, item.tax_amount, sale.currency);
  const cost = returnAmounts(line.quantity, prior, quantity, item.total_cost, "0", sale.currency);
  if (!share || !decimal(share.credit, 2) || !cost ||
      decimal(share.subtotal, 2) !== decimal(amount, 2) || decimal(share.tax, 2) !== decimal(tax, 2)) {
    throw new Error("Check the quantity left to return, price and tax on this receipt.");
  }
  const memo: ShopCredit = {
    invoice_id: id, date, due_date: date, currency: sale.currency, status: "credit_open",
    customer_id: customerId, customer_name: name, source_receipt_id: receiptId, source_receipt_line: lineNo, returned_unit: item.unit, destination,
    open_amount: "-" + share.credit, grand_total: "-" + share.credit,
    subtotal: moneyString(-decimal(share.subtotal, 2)!, 2), tax_amount: moneyString(-decimal(share.tax, 2)!, 2),
    activity: [], lines: [{ ...line, quantity, description: line.description + " · Receipt " + receiptId }],
  };
  const returned = { credit_id: id, line_no: lineNo, date, quantity };
  const updated = { ...receipt, counter_sale: { ...sale, returns: [...returns, returned] } };
  const quarantine = destination === "quarantine";
  recordSampleMovement(client, {
    tenant, company, currency: sale.currency, name: line.description, part, plant: sale.plant, date,
    location: item.storage_location, lot: item.lot_id ?? "", unit: item.unit, difference: quantity,
    price: (Number(cost.credit) / Number(quantity)).toFixed(6),
    reason: (quarantine ? "Hold for inspection" : "Return to stock") + " · Receipt " + receiptId,
    returned: {
      creditId: id, totalCost: cost.credit, quarantine, serial: item.serial_no,
      sale: { id: receiptId, date: receipt.date, order_id: sale.pickup?.order_id },
    },
  });
  if (sale.pickup) {
    const key = ["sample-deliveries", tenant, company, sale.pickup.order_id];
    const entry = { id, date, subtotal: share.subtotal, cost: cost.credit };
    client.setQueryData<SampleDelivery[]>(key, rows => rows?.map(delivery => delivery.receipt?.id !== receiptId ? delivery :
      { ...delivery, receipt: { ...delivery.receipt, returns: [...(delivery.receipt.returns ?? []), entry] } }));
  }
  record(client, tenant, [memo, ...invoices.map(row => row === receipt ? updated : row)]);
  return memo;
}

export function printShopReceipt(receipt: Receipt, gift: boolean) {
  const sale = receipt.counter_sale;
  const money = (value: string) => formatMoney(value, sale.currency);
  const cash = sale.cash_tendered && cashChange(
    sale.payment === "split" ? (sale.cash_amount ?? receipt.amount_paid) : receipt.amount_paid,
    sale.cash_tendered,
    sale.currency,
  );
  const credit = sale.credit;
  const rows = receiptItems(sale, receipt.lines).map((item, index) => gift ? [item.label, item.quantityLabel] :
    [item.label, item.quantityLabel, money(item.unit_price), money(stockLine(receipt, index).subtotal)]);
  return printLedgerTable({
    title: sampleCompanies.smb_general.name + (gift ? " · Gift receipt" : " · Paid receipt"),
    subtitle: [receipt.invoice_id, formatShortDate(receipt.date, true), "Sample"].join(" · "),
    headers: gift ? ["Item", "Quantity"] : ["Item", "Quantity", "Unit price", "Amount"],
    rows: gift ? rows : [
      ...(sale.pickup ? [["Order", sale.pickup.order_id, "", receipt.customer_name]] : []),
      ...rows,
      ["Sales tax", "", "", money(receipt.tax_amount)],
      ["Total", "", "", money(receipt.grand_total)],
      ...(credit ? [
        ["Store credit", credit.credit_id, "", money(credit.amount)],
        ["Credit left", "", "", money(moneyString(decimal(credit.available, 2)! - decimal(credit.amount, 2)!, 2))],
      ] : []),
      ...(sale.payment !== "credit" ? [[sale.payment === "cash" ? "Paid by cash" : "Paid by card", "", "", money(receipt.amount_paid)]] : []),
      ...(cash ? [["Cash received", "", "", money(cash.received)], ["Change", "", "", money(cash.change)]] : []),
    ],
    rightAlignCols: gift ? [1] : [1, 2, 3],
  });
}

export function printShopCredit(memo: ShopCredit) {
  const money = (value: string) => formatMoney(value.replace(/^-/, ""), memo.currency);
  const [line] = memo.lines;
  return printLedgerTable({
    title: sampleCompanies.smb_general.name + " · Store credit",
    subtitle: [memo.invoice_id, memo.customer_name, formatShortDate(memo.date, true), "Sample"].join(" · "),
    headers: ["Item", "Quantity", "Amount"],
    rows: [
      [line.description, itemQuantity(line.quantity, memo.returned_unit), money(memo.subtotal)],
      ["Sales tax", "", money(memo.tax_amount)],
      ["Store credit issued", "", money(memo.grand_total)],
      ...memo.activity.map(entry => ["Used on " + entry.reference, formatShortDate(entry.date, true), money(entry.amount)]),
      ["Credit left", "", money(memo.open_amount)],
    ],
    rightAlignCols: [1, 2],
  });
}
