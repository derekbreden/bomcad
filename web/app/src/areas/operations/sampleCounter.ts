import type { QueryClient } from "@tanstack/react-query";
import { sampleCompanies } from "../../lib/studios";
import { formatMoney, formatShortDate } from "../../lib/format";
import type { StockMovementDto } from "../../types/domain";
import { printLedgerTable } from "../books/components/booksExportUtils";
import type { CounterCredit, CounterSale } from "../books/invoicePdf";
import { cashChange, saleTotals } from "../books/receiptAmounts";
import { sampleIssue } from "./InventorySample";
import { refreshSampleSupply } from "./SalesSampleOrders";

export interface Receipt {
  invoice_id: string;
  date: string;
  counter_sale: CounterSale;
  subtotal: string;
  tax_amount: string;
  grand_total: string;
  amount_credited?: string;
  amount_paid: string;
  customer_id?: string;
  customer_name: string;
  lines: [{ description: string; quantity: string; unit_price: string }];
}

export interface SaleRequest {
  receipt_id: string;
  date: string;
  currency: string;
  company: string;
  part_id: string;
  plant: string;
  storage_location: string;
  lot_id?: string;
  serial_no?: string;
  quantity: string;
  unit_price: string;
  tax_rate: string;
  amount_paid: string;
  payment: CounterSale["payment"];
  credit?: CounterCredit;
  cash_tendered?: string;
}

type ShopReceipt = Receipt & { status: "paid"; due_date: string };

const key = (tenant: string) => ["counter-receipts", tenant];

export function shopReceipts(client: QueryClient, tenant: string) {
  return client.getQueryData<ShopReceipt[]>(key(tenant)) ?? [];
}

export function sellAtCounter(
  client: QueryClient, tenant: string, item: { name: string; partId: string; unit: string }, sale: SaleRequest,
): ShopReceipt {
  const shop = sampleCompanies.smb_general;
  const totals = saleTotals(sale.quantity, sale.unit_price, sale.tax_rate, sale.currency);
  if (sale.payment === "credit" || sale.credit || !totals || totals.paid !== sale.amount_paid || item.partId !== sale.part_id ||
      tenant !== shop.slug || sale.company !== shop.code || sale.currency !== "USD") {
    throw new Error("Check the item, price and amount received.");
  }
  if (sale.cash_tendered !== undefined &&
      (sale.payment !== "cash" || !cashChange(totals.paid, sale.cash_tendered, sale.currency))) {
    throw new Error("Check the cash received.");
  }
  const receipts = shopReceipts(client, tenant);
  const previous = receipts.find(r => r.invoice_id === sale.receipt_id);
  if (previous) {
    const { date, counter_sale: saved, lines: [line] } = previous;
    if (date !== sale.date || line.quantity !== sale.quantity || line.unit_price !== sale.unit_price ||
        saved.part_id !== sale.part_id || saved.payment !== sale.payment || saved.tax_rate !== sale.tax_rate ||
        saved.cash_tendered !== sale.cash_tendered || saved.plant !== sale.plant || saved.storage_location !== sale.storage_location ||
        saved.lot_id !== sale.lot_id || saved.serial_no !== sale.serial_no) {
      throw new Error("That receipt number belongs to a different sale.");
    }
    return previous;
  }
  const [cost] = sampleIssue(client, tenant, sale.company, sale.plant, [{
    part: item.partId, unit: item.unit, quantity: Number(sale.quantity), shelf: sale,
  }], sale.receipt_id, "shipment");
  const history = client.getQueryData<{ movements: StockMovementDto[] }>(["ledger-movements", tenant, ""]);
  const receipt: ShopReceipt = {
    invoice_id: sale.receipt_id, date: sale.date, due_date: sale.date, status: "paid", customer_name: "Walk-in",
    subtotal: totals.subtotal, tax_amount: totals.tax, grand_total: totals.paid, amount_paid: totals.paid,
    lines: [{ description: item.name, quantity: sale.quantity, unit_price: sale.unit_price }],
    counter_sale: {
      company: sale.company, currency: sale.currency, payment: sale.payment, tax_rate: sale.tax_rate,
      cash_tendered: sale.cash_tendered,
      plant: sale.plant, storage_location: sale.storage_location, lot_id: sale.lot_id, serial_no: sale.serial_no,
      part_id: item.partId, unit: item.unit, unit_cost: (cost / Number(sale.quantity)).toFixed(6),
      total_cost: cost.toFixed(2), stock_event_id: history!.movements[0].id,
    },
  };
  client.setQueryDefaults(key(tenant), { gcTime: Infinity });
  client.setQueryData(key(tenant), [receipt, ...receipts]);
  refreshSampleSupply(client, tenant, sale.company);
  return receipt;
}

export function printShopReceipt(receipt: Receipt, gift: boolean) {
  const sale = receipt.counter_sale;
  const item = receipt.lines[0];
  const money = (value: string) => formatMoney(value, sale.currency);
  const cash = sale.cash_tendered && cashChange(receipt.amount_paid, sale.cash_tendered, sale.currency);
  return printLedgerTable({
    title: sampleCompanies.smb_general.name + (gift ? " · Gift receipt" : " · Paid receipt"),
    subtitle: [receipt.invoice_id, formatShortDate(receipt.date, true), "Sample"].join(" · "),
    headers: gift ? ["Item", "Quantity"] : ["Item", "Quantity", "Unit price", "Amount"],
    rows: gift ? [[item.description, item.quantity]] : [
      [item.description, item.quantity, money(item.unit_price), money(receipt.subtotal)],
      ["Sales tax", "", "", money(receipt.tax_amount)],
      [sale.payment === "cash" ? "Paid by cash" : "Paid by card", "", "", money(receipt.amount_paid)],
      ...(cash ? [["Cash received", "", "", money(cash.received)], ["Change", "", "", money(cash.change)]] : []),
    ],
    rightAlignCols: [1, 2, 3],
  });
}
