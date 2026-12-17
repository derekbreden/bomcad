import { useRef, useState, type FormEvent } from "react";
import { formatMoney } from "../../lib/format";
import { exportRowsToCsv } from "./components/booksExportUtils";
import { readTableFile, spreadsheetFiles } from "../../lib/table/table";
import { compareBankFiles, readBankFile, type BankFileRow } from "./bankFileComparison";
import { moneyString } from "./receiptAmounts";

const amount = (value: bigint) => formatMoney(moneyString(value, 2));
const spreadsheetText = (value: string) => /^[=+\-@]/.test(value) ? "'" + value : value;

function FileRows({ label, rows }: { label: string; rows: BankFileRow[] }) {
  return <section className="bank-file-result">
    <h2>{label} ({rows.length})</h2>
    {rows.length > 0 && <table className="data-table stack-on-phone">
      <thead><tr><th>Date</th><th>Reference</th><th>Description</th><th className="align-right">Amount</th></tr></thead>
      <tbody>{rows.map((row, index) => <tr key={index}>
        <td data-label="Date">{row.date}</td><td data-label="Reference">{row.reference}</td>
        <td data-label="Description">{row.description}</td>
        <td data-label="Amount" className="align-right money">{amount(row.amount)}</td>
      </tr>)}</tbody>
    </table>}
  </section>;
}

export function BankFileReview() {
  const [bank, setBank] = useState<File>();
  const [register, setRegister] = useState<File>();
  const [review, setReview] = useState<ReturnType<typeof compareBankFiles>>();
  const [error, setError] = useState("");
  const reading = useRef(0);

  function choose(file: File | undefined, setFile: (file?: File) => void) {
    reading.current++;
    setReview(undefined);
    setError("");
    setFile(file);
  }

  async function compare(event: FormEvent) {
    event.preventDefault();
    if (!bank || !register) return;
    const sequence = ++reading.current;
    setReview(undefined);
    setError("");
    try {
      const [statement, ledger] = await Promise.all([readTableFile(bank), readTableFile(register)]);
      const result = compareBankFiles(readBankFile(statement, bank.name), readBankFile(ledger, register.name));
      if (reading.current === sequence) setReview(result);
    } catch (issue) {
      if (reading.current === sequence) setError(issue instanceof Error ? issue.message : "Couldn’t open the files.");
    }
  }

  return <section className="bank-file-review">
    <form onSubmit={event => void compare(event)}>
      <label>Bank statement · CSV or Excel<input type="file" accept={spreadsheetFiles} required
        onChange={event => choose(event.currentTarget.files?.[0], setBank)}/></label>
      <label>Check register · CSV or Excel<input type="file" accept={spreadsheetFiles} required
        onChange={event => choose(event.currentTarget.files?.[0], setRegister)}/></label>
      <p>Use the same account and period. Include Date, Amount and a check or reference number if available. Use negative amounts for withdrawals.</p>
      <button className="btn btn-primary" type="submit" disabled={!bank || !register}>Compare files</button>
    </form>
    {error && <p role="alert">{error}</p>}
    {review && <>
      <section className="bank-file-result" aria-live="polite">
        <h2>Paired by reference and amount ({review.pairs.length})</h2>
        {review.pairs.length > 0 && <ul>{review.pairs.map(([statement, ledger], index) =>
          <li key={index}>{statement.reference} · {amount(statement.amount)} · Bank {statement.date} · Register {ledger.date}</li>)}</ul>}
      </section>
      <FileRows label="Bank rows to review" rows={review.bank}/>
      <FileRows label="Register rows to review" rows={review.register}/>
      <button type="button" className="btn" onClick={() => {
        const rows = (side: string, entries: BankFileRow[]) => entries.map(row =>
          [side, ...[row.date, row.reference, row.description].map(spreadsheetText), moneyString(row.amount, 2)]);
        exportRowsToCsv("Bank rows to review.csv", ["Source", "Date", "Reference", "Description", "Amount"],
          [...rows("Bank", review.bank), ...rows("Register", review.register)]);
      }}>Download rows to review</button>
      <p><a href="../checkbook/">Match and clear entries in your company checkbook</a></p>
    </>}
  </section>;
}
