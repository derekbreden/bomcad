import { useEffect, useState } from "react";
import { createPortal, flushSync } from "react-dom";
import { inBrowserSample } from "../../../lib/browserSample";
import { countOf, formatShortDate } from "../../../lib/format";
import type { CounterDay } from "../counterDays";
import "./countPaper.css";

interface Props {
  day: CounterDay;
  shop: string;
  count?: { opening: string; removed: string; expected: string; counted: string; difference: string };
  payments: string[][];
  sales: string[][];
  money: (amount: bigint) => string;
  detail: (entry: CounterDay["entries"][number]) => string;
}

function Figures({ title, rows }: { title: string; rows: string[][] }) {
  return <section>
    <h2>{title}</h2>
    <dl>{rows.map(([label, amount]) => <div key={label}><dt>{label}</dt><dd>{amount}</dd></div>)}</dl>
  </section>;
}

export function CountPaper({ day, shop, count, payments, sales, money, detail }: Props) {
  const [printing, setPrinting] = useState(false);
  useEffect(() => {
    const start = () => flushSync(() => setPrinting(true));
    const finish = () => setPrinting(false);
    window.addEventListener("beforeprint", start);
    window.addEventListener("afterprint", finish);
    return () => {
      window.removeEventListener("beforeprint", start);
      window.removeEventListener("afterprint", finish);
    };
  }, []);
  if (!printing) return null;
  return createPortal(<article className="count-paper">
    <table>
      <thead><tr><th colSpan={3}>
        <header>
          <div>
            <h1>{shop}</h1>
            Company {day.company} · Location {day.plant} · {day.currency}
          </div>
          <div>
            <strong>Draft cash count{inBrowserSample && " · Sample"}</strong>
            {formatShortDate(day.date, true)}
          </div>
        </header>
      </th></tr></thead>
      {!count ? <tbody><tr><td colSpan={3}>Cash count incomplete</td></tr></tbody> : <tbody>
        <tr><td colSpan={3}>
          <dl className="count-equation">
            <div><dt>Opening cash</dt><dd>{count.opening}</dd></div>
            <div><dt>Cash received</dt><dd>{money(day.cash)}</dd></div>
            <div><dt>Cash taken out</dt><dd>{count.removed}</dd></div>
            <div><dt>Expected cash</dt><dd>{count.expected}</dd></div>
          </dl>
          <div className="count-result">
            <span>Counted cash <strong>{count.counted}</strong></span>
            <strong>{count.difference}</strong>
          </div>
          <div className="count-handoff">
            <span>Counted by</span><span>Received by</span><span>Time</span>
            <span>Notes</span>
          </div>
          <div className="count-summary">
            <Figures title="Payments" rows={payments} />
            <Figures title="Sales and returns" rows={sales} />
          </div>
        </td></tr>
        <tr><th>{countOf(day.entries.length, "counter record")}</th><th>Payment or return</th><th>With tax</th></tr>
        {day.entries.map(entry => {
          const paid = entry.amount - (entry.used ?? 0n);
          return <tr key={entry.id}>
            <td>{entry.id}</td>
            <td>{detail(entry)}
              {entry.tendered !== undefined && entry.tendered > paid && <small>
                {entry.used ? <br /> : " · "}{money(entry.tendered)} tendered · {money(entry.tendered - paid)} change
              </small>}
            </td>
            <td>{money(entry.source ? -entry.amount : entry.amount)}</td>
          </tr>;
        })}
      </tbody>}
    </table>
  </article>, document.body);
}
