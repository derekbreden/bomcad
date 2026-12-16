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
  amount: number;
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
  const totals = new Map<string, number>();
  for (const row of rows) {
    totals.set(row.currency, (totals.get(row.currency) ?? 0) + row.amount);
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
              <tr><th>Order</th><th>Customer</th><th>Ship date</th><th>Status</th><th>Order total</th></tr>
            </thead>
            <tbody>
              {rows.map((row) => (
                <tr key={row.order}>
                  <td>{row.order}</td><td>{row.customer}</td><td>{row.date}</td><td>{row.status}</td>
                  <td>{formatMoney(row.amount, row.currency)}</td>
                </tr>
              ))}
              {[...totals].map(([currency, total]) => (
                <tr key={currency}><th colSpan={4}>Total · {currency}</th><th>{formatMoney(total, currency)}</th></tr>
              ))}
            </tbody>
          </table>
        </article>, document.body)}
    </>
  );
}
