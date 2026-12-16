import { useEffect, useState } from "react";
import { createPortal, flushSync } from "react-dom";
import { Printer } from "lucide-react";
import { formatMoney } from "../../lib/format";
import "./salesOrderPrint.css";

export interface PrintedOrder {
  order: string;
  customer: string;
  date: string;
  status: string;
  amount?: number;
  pickup?: boolean;
  amountLabel?: string;
  currency: string;
}

interface Props {
  company: string;
  orders: () => PrintedOrder[];
}

export function SalesOrderPrint({company, orders}: Props) {
  const [printing, setPrinting] = useState(false);
  useEffect(() => {
    const start = () => {
      if (!document.querySelector("dialog.shop-dialog[open]")) flushSync(() => setPrinting(true));
    };
    const finish = () => setPrinting(false);
    window.addEventListener("beforeprint", start);
    window.addEventListener("afterprint", finish);
    return () => {
      window.removeEventListener("beforeprint", start);
      window.removeEventListener("afterprint", finish);
    };
  }, []);
  const rows = printing ? orders() : [];
  const pickups = rows.some(row => row.pickup);
  const mixed = pickups && rows.some(row => !row.pickup);
  const totals = new Map<string, { currency: string; amount: number }>();
  for (const row of rows) {
    if (row.amount === undefined) continue;
    const key = (row.amountLabel ?? (mixed ? "Order total" : "Total")) + " · " + row.currency;
    totals.set(key, { currency: row.currency, amount: (totals.get(key)?.amount ?? 0) + row.amount });
  }

  return (
    <>
      <button type="button" className="btn" onClick={() => window.print()}>
        <Printer size={13} />Print list
      </button>
      {printing && createPortal(
        <article className="sales-print">
          <p>{company}</p>
          <h1>Sales orders</h1>
          <table>
            <thead>
              <tr><th>Order</th><th>Customer</th><th>{mixed ? "Requested" : pickups ? "Scheduled pickup" : "Ship date"}</th>
                <th>Status</th><th>{pickups ? "Amount" : "Order total"}</th></tr>
            </thead>
            <tbody>
              {rows.map((row) => (
                <tr key={row.order}>
                  <td>{row.order}</td><td>{row.customer}</td>
                  <td>{mixed && (row.pickup ? "Pickup " : "Ship ")}{row.date}</td><td>{row.status}</td>
                  <td>{row.amount === undefined ? "—" : formatMoney(row.amount, row.currency)}
                    {row.amountLabel && <div>{row.amountLabel}</div>}</td>
                </tr>
              ))}
              {[...totals].map(([label, { currency, amount }]) => (
                <tr key={label}><th colSpan={4}>{label}</th><th>{formatMoney(amount, currency)}</th></tr>
              ))}
            </tbody>
          </table>
        </article>, document.body)}
    </>
  );
}
