import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import type { Orchard } from "../sampleBooks";
import { countOf, formatMoney, formatShortDate, parseDecimal } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import type { JournalEntryView } from "../../../types/domain";
import { resolveRegisterPayeeAndMemo, type RegisterEntryWithPayee } from "./checkbookRecords";
import { cleanCheckbookMemo, cleanCheckbookText, formatCheckbookRef, getHumanEntryDescription } from "./booksExportUtils";

export interface AccountTrace {
  line: string;
  accountCode: string;
  accountName: string;
  amount: number;
}

interface Contribution {
  entry: RegisterEntryWithPayee;
  amount: string;
}

interface Posting extends Contribution {
  sources: Contribution[];
}

type Basis = "cash" | "accrual";

function samplePostings(sample: Orchard, account: string, basis: Basis, dates: { from: string; to: string }): Posting[] {
  const revenue = sample.report[basis].part_i_income.some(line =>
    line.accounts?.some(a => a.account_code === account));
  const amount = (entry: JournalEntryView) => entry.lines
    .filter(line => line.account === account)
    .reduce((sum, line) => sum + (parseDecimal(line.debit) - parseDecimal(line.credit)) * (revenue ? -1 : 1), 0);
  const entries = basis === "cash" ? sample.register : [...sample.register, ...sample.otherEntries];
  const rows: Posting[] = [];
  for (const entry of entries) {
    if (entry.date < dates.from || entry.date > dates.to) continue;
    const sources: Contribution[] = [];
    let recognized = amount(entry);
    if (basis === "cash") {
      for (const link of sample.settlements.filter(s => s.payment === entry.id)) {
        const source = sample.otherEntries.find(e => e.id === link.source);
        if (!source || !amount(source)) continue;
        sources.push({ entry: source, amount: amount(source).toFixed(2) });
        recognized += amount(source);
      }
    }
    if (!recognized) continue;
    const payee_name = sample.checks.find(check => check.journal_entry_id === entry.id)?.payee_name;
    rows.push({ entry: payee_name ? { ...entry, payee_name } : entry, amount: recognized.toFixed(2), sources });
  }
  return rows.sort((a, b) => b.entry.date.localeCompare(a.entry.date));
}

function JournalLines({ entry, account, description }: { entry: JournalEntryView; account: string; description?: string }) {
  const summary = description?.toLowerCase().split(" · ") ?? [];
  return <dl>
    {entry.lines.map((line, i) => {
      const debit = parseDecimal(line.debit) > 0;
      const memo = cleanCheckbookMemo(line.memo, line.account_name);
      return <div key={i} className={line.account === account ? "is-source" : undefined}>
        <dt>{line.account} · {line.account_name}{memo && !summary.includes(memo.toLowerCase()) && <small>{memo}</small>}</dt>
        <dd className="num">{debit ? "Debit" : "Credit"} {formatMoney(debit ? line.debit : line.credit)}</dd>
      </div>;
    })}
  </dl>;
}

function PostedEntry({ row, account }: { row: Posting; account: string }) {
  const { entry, amount, sources } = row;
  const reference = formatCheckbookRef(entry.reference).replace(/^CHK-/, "Check #");
  const { payee, memo } = resolveRegisterPayeeAndMemo(entry, entry.lines.filter(l => l.account === account));
  const description = memo?.replace(/^Pay AP Bill\s+/i, "Payment for bill ").replace(/\s*\(Check #\d+\)$/i, "");
  const sourceRows = sources.map(source => ({ ...source, description: cleanCheckbookText(getHumanEntryDescription(source.entry)) }));
  return (
    <article className="report-posting">
      <small>{formatShortDate(entry.date, true)}{reference !== "—" && ` · ${reference}`}</small>
      <h3>{payee}<span className="num">{formatMoney(amount)}</span></h3>
      {description && <span className="cell-muted">{description}</span>}
      {sourceRows.map(({ entry: source, amount: applied, description }) => (
        <div className="posting-source" key={source.id}>
          <small>Original entry · {formatShortDate(source.date, true)}</small>
          <div>{description}</div>
          {(sources.length > 1 || parseDecimal(applied) !== parseDecimal(source.total_debit)) &&
            <div>Included here · {formatMoney(applied)}</div>}
        </div>
      ))}
      <details>
        <summary>Journal lines</summary>
        <JournalLines entry={entry} account={account} description={description} />
        {sourceRows.map(({ entry: source, description }) => <div key={source.id}>
          <small>Original entry · {formatShortDate(source.date, true)}</small>
          <JournalLines entry={source} account={account} description={description} />
        </div>)}
      </details>
    </article>
  );
}

export function ScheduleFEntries({ trace, dates, sample, basis, onClose }: {
  trace: AccountTrace;
  dates: { from: string; to: string };
  sample?: Orchard;
  basis: Basis;
  onClose: () => void;
}) {
  const { activeTenant, activeCompany, liveAuthenticated } = useAppState();
  const { accountCode, accountName, line, amount } = trace;
  const entries = useQuery({
    queryKey: ["statements", activeTenant, activeCompany, "account-activity", basis, dates.from, dates.to, accountCode],
    queryFn: () => bomcadApi.booksOp<Posting[]>(activeTenant, "books.reports.account_activity", {
      company: activeCompany, account: accountCode, from: dates.from, to: dates.to, basis,
    }),
    enabled: !sample && liveAuthenticated, retry: false,
  });
  const rows = sample ? samplePostings(sample, accountCode, basis, dates) : entries.data ?? [];
  return (
    <DrawerModal open variant="drawer" width="md" testId="schedule-f-entries" onClose={onClose}
      title={accountName || accountCode} subtitle={`Schedule F · Line ${line} · ${basis === "cash" ? "Cash" : "Accrual"} · ${formatMoney(amount)}`}>
      {entries.isError ? <p role="alert">Couldn’t load entries. <button className="btn-link" onClick={() => void entries.refetch()}>Try again</button></p>
        : entries.isLoading ? <p>Loading entries…</p> : <>
          <p className="cell-muted">{countOf(rows.length, "entry", "entries")} · {formatShortDate(dates.from, true)}
            {dates.from !== dates.to && ` – ${formatShortDate(dates.to, true)}`}</p>
          {rows.map(row => <PostedEntry key={row.entry.id} row={row} account={accountCode} />)}
        </>}
    </DrawerModal>
  );
}
