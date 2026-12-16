import { useState } from "react";
import { formatMoney, formatShortDate, formatSignedMoney } from "../../../lib/format";
import type { PcMarsPreviewEntryDto } from "../../../types/domain";

const pageSize = 12;

export function PcMarsTransactions({ entries }: { entries: PcMarsPreviewEntryDto[] }) {
  const [first, setFirst] = useState(0);
  const end = Math.min(first + pageSize, entries.length);
  return (
    <>
      {entries.length > pageSize && (
        <div className="card-header">
          <span className="num">{first + 1}–{end} of {entries.length}</span>
          <div className="view-actions">
            <button type="button" className="btn btn-xs" disabled={!first} onClick={() => setFirst(first - pageSize)}>
              Previous
            </button>
            <button type="button" className="btn btn-xs" disabled={end === entries.length} onClick={() => setFirst(end)}>
              Next
            </button>
          </div>
        </div>
      )}
      <div className="table-wrap">
        <table className="data-table stack-on-phone books-report-rows" aria-label="PcMars transactions">
          <thead>
            <tr>
              <th>Date</th>
              <th>Ref.</th>
              <th>Payee or memo</th>
              <th>Account</th>
              <th className="align-right">Amount</th>
            </tr>
          </thead>
          <tbody>
            {entries.slice(first, end).map((row) => (
              <tr key={row.entry_id}>
                <td data-label="Date">{formatShortDate(row.date, true)}</td>
                <td data-label="Ref." className="num">{row.reference || "—"}</td>
                <td data-label="Payee or memo">
                  <div>
                    {row.description}
                    {row.already_posted && <div className="cell-muted">Already posted</div>}
                  </div>
                </td>
                <td data-label="Account">
                  <div>
                    {row.account_code} · {row.account_name}
                    <div className="cell-muted">
                      {[row.enterprise, [row.quantity, row.unit].filter(Boolean).join(" ")].filter(Boolean).join(" · ")}
                    </div>
                  </div>
                </td>
                <td className="align-right money" data-label="Amount">
                  {row.bank_change == null ? "Journal " + formatMoney(row.total_debit) : formatSignedMoney(row.bank_change)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </>
  );
}
