import { useEffect, useRef, useState, type FormEvent } from "react";
import { Download } from "lucide-react";
import { formatMoney, formatShortDate } from "../../lib/format";
import { readTableFile, spreadsheetFiles } from "../../lib/table/table";
import { OpenInWorkspace } from "../../kept/OpenInWorkspace";
import { saveFile } from "../../kept/save";
import { OpenWorkFile, SavedWork } from "../../kept/SavedWork";
import { sheetPdf } from "../../kept/sheet";
import { useKeptWork, useWorkDrop } from "../../kept/useKeptWork";
import { newWork } from "../../kept/work";
import { readBankFile, type BankFileRow } from "./bankFileComparison";
import { bankChecks, blankCheck, checkResult, checkSheet, keptRow } from "./bankCheckWork";
import { moneyString } from "./receiptAmounts";

const amount = (value: bigint) => formatMoney(moneyString(value, 2));

function FileRows({ label, rows }: { label: string; rows: BankFileRow[] }) {
  return <section className="bank-file-result">
    <h2>{label} ({rows.length})</h2>
    {rows.length > 0 && <table className="data-table stack-on-phone">
      <thead><tr><th>Date</th><th>Reference</th><th>Description</th><th className="align-right">Amount</th></tr></thead>
      <tbody>{rows.map((row, index) => <tr key={index}>
        <td data-label="Date">{row.date}</td><td data-label="Reference">{row.reference || "—"}</td>
        <td data-label="Description">{row.description}</td>
        <td data-label="Amount" className="align-right money">{amount(row.amount)}</td>
      </tr>)}</tbody>
    </table>}
  </section>;
}

export function BankFileReview() {
  const kept = useKeptWork([bankChecks], bankChecks, () => newWork(bankChecks, blankCheck()));
  const [files, setFiles] = useState<{ bank?: File; register?: File }>();
  const [error, setError] = useState("");
  const [listing, setListing] = useState(false);
  const [pdf, setPdf] = useState<{ id: string; at: string; blob: Blob }>();
  const reading = useRef(0);
  const work = kept.opened?.work;
  const compared = Boolean(work?.draft.bank.rows.length);

  useEffect(() => {
    if (!work || !compared) return;
    let live = true;
    void sheetPdf(checkSheet(work), bankChecks, work).then(blob => {
      if (live) setPdf({ id: work.id, at: work.updatedAt, blob });
    }, () => undefined);
    return () => { live = false; };
  }, [work, compared]);

  function showCheck() {
    reading.current++;
    setFiles(undefined);
    setListing(false);
    setError("");
  }

  const open = async (input: File | string) => {
    const sequence = ++reading.current;
    setError("");
    const result = await kept.open(input).catch(() => undefined);
    if (reading.current !== sequence) return;
    if (!result) setError("Choose the PDF of rows to review saved here.");
    else showCheck();
  };
  const holding = useWorkDrop(input => void open(input));

  function choose(side: "bank" | "register", file?: File) {
    reading.current++;
    setError("");
    setFiles(current => ({ ...current, [side]: file }));
  }

  async function compare(event: FormEvent) {
    event.preventDefault();
    const { bank, register } = files ?? {};
    if (!bank || !register || !work) return;
    const sequence = ++reading.current;
    setError("");
    try {
      const [statement, ledger] = await Promise.all([readTableFile(bank), readTableFile(register)]);
      const check = {
        bank: { name: bank.name, rows: readBankFile(statement, bank.name).map(keptRow) },
        register: { name: register.name, rows: readBankFile(ledger, register.name).map(keptRow) },
      };
      if (reading.current !== sequence) return;
      await kept.keep(compared ? newWork(bankChecks, check) : { ...work, draft: check, updatedAt: new Date().toISOString() },
        compared ? undefined : work);
      if (reading.current === sequence) showCheck();
    } catch (issue) {
      if (reading.current === sequence) setError(issue instanceof Error ? issue.message : "Couldn’t open the files.");
    }
  }

  if (!work) return <p className="tool-opening" role="status">Opening the file check…</p>;
  const review = compared && !files ? checkResult(work.draft) : undefined;
  const paper = pdf?.id === work.id && pdf.at === work.updatedAt ? pdf.blob : undefined;
  return <section className={"bank-file-review" + (holding ? " kept-holding" : "")}>
    <div className="kept-toolbar">
      {review && !listing && <button className="btn" type="button" onClick={() => {
        setError("");
        setFiles({});
      }}>Compare new files</button>}
      {listing
        ? <button type="button" className="btn" onClick={() => setListing(false)}>Back to current check</button>
        : <button type="button" className="btn btn-ghost" onClick={() => setListing(true)}>Saved checks</button>}
      <OpenWorkFile label="Open PDF" onOpen={file => void open(file)} />
    </div>
    {!review && <div hidden={listing}>
      <form onSubmit={event => void compare(event)}>
        <label>Bank statement · CSV or Excel<input type="file" accept={spreadsheetFiles} required
          onChange={event => choose("bank", event.currentTarget.files?.[0])}/></label>
        <label>Check register · CSV or Excel<input type="file" accept={spreadsheetFiles} required
          onChange={event => choose("register", event.currentTarget.files?.[0])}/></label>
        <p>Use the same account and period. Include a date and any check or reference numbers. Use negative withdrawals in Amount, or separate columns for payments and deposits.</p>
        <button className="btn btn-primary" type="submit" disabled={!files?.bank || !files.register}>Compare files</button>
        {files && compared && <button className="btn" type="button" onClick={showCheck}>Back to previous check</button>}
      </form>
    </div>}
    {error && <p role="alert">{error}</p>}
    {listing ? <SavedWork kind={bankChecks} detail={check => check.register.name}
      state={saved => formatShortDate(saved.updatedAt.slice(0, 10), true)}
      onOpen={saved => { kept.show(saved); showCheck(); }} /> : review && <>
        <p className="kept-status" role="status">{work.draft.bank.name} · {work.draft.register.name} · {formatShortDate(work.updatedAt.slice(0, 10), true)}</p>
        <FileRows label="Bank rows to review" rows={review.bank}/>
        <FileRows label="Register rows to review" rows={review.register}/>
        {kept.unkept && <p className="kept-status" role="status">This check couldn’t be kept on this device. Download its PDF to keep it.</p>}
        <div className="kept-toolbar">
          <button type="button" className="btn" disabled={!paper}
            onClick={() => paper && void saveFile(paper, `${work.draft.register.name.replace(/\.[^.]+$/, "")} - Rows to review - ${work.updatedAt.slice(0, 10)}.pdf`)}>
            <Download size={15} /> {paper ? "Download PDF" : "Preparing PDF…"}
          </button>
        </div>
        <section className="bank-file-result">
          <h2>Paired by reference and amount ({review.pairs.length})</h2>
          {review.pairs.length > 0 && <ul>{review.pairs.map(([statement, ledger]) =>
            <li key={statement.reference}>
              <strong>{statement.reference} · {amount(statement.amount)}</strong>
              {" · Bank "}{statement.date} {statement.description}
              {" · Register "}{ledger.date} {ledger.description}
            </li>)}</ul>}
        </section>
        <OpenInWorkspace kind={bankChecks} work={work} />
    </>}
  </section>;
}
