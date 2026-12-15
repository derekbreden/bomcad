import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import type { Orchard } from "../sampleBooks";
import { countOf, formatMoney, formatShortDate, parseDecimal } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import type { JournalEntryView } from "../../../types/domain";
import { resolveRegisterPayeeAndMemo } from "./checkbookRecords";
import { formatCheckbookRef } from "./booksExportUtils";

export interface AccountTrace {
  line: string;
  accountCode: string;
  accountName: string;
  amount: number;
}

function PostedEntry({ entry, account }: { entry: JournalEntryView; account: string }) {
  const credits = entry.lines.filter((line) => parseDecimal(line.credit) > 0);
  const debits = entry.lines.filter((line) => parseDecimal(line.debit) > 0);
  const reference = formatCheckbookRef(entry.reference);
  const { payee, memo } = resolveRegisterPayeeAndMemo(entry, entry.lines.filter((l) => l.account !== "1100"));
  return (
    <article className="report-posting">
      <small>{formatShortDate(entry.date, true)}{reference !== "—" && ` · ${reference}`}</small>
      <h3>{payee}</h3>
      {memo && <span className="cell-muted">{memo}</span>}
      {[credits, debits].map((lines, index) => (
        <dl key={index}>
          {lines.map((line, i) => (
            <div key={i} className={line.account === account ? "is-source" : undefined}>
              <dt>{line.account_name || line.account}</dt>
              <dd className="num">{formatMoney(index ? line.debit : line.credit)}</dd>
            </div>
          ))}
        </dl>
      ))}
    </article>
  );
}

export function ScheduleFEntries({ trace, dates, sample, basis, onClose }: {
  trace: AccountTrace;
  dates: { from: string; to: string };
  sample?: Orchard;
  basis: "cash" | "accrual";
  onClose: () => void;
}) {
  const { activeTenant, liveAuthenticated } = useAppState();
  const { accountCode, accountName, line, amount } = trace;
  const entries = useQuery({
    queryKey: ["finance-journal", activeTenant, accountCode, dates.from, dates.to, "", false],
    queryFn: () => bomcadApi.getFinanceJournal(activeTenant, {
      account: accountCode, from: dates.from || undefined, to: dates.to || undefined,
      include_reversed: false, order: "desc", limit: 200,
    }),
    enabled: !sample && liveAuthenticated, retry: false,
  });
  const rows = sample ? [...sample.register, ...sample.otherEntries]
    .filter((e) => e.lines.some((l) => l.account === accountCode))
    .sort((a, b) => b.date.localeCompare(a.date)) : entries.data?.entries ?? [];
  const total = entries.data?.total ?? rows.length;
  const ledger = Math.abs(rows.flatMap((e) => e.lines).reduce((sum, item) =>
    item.account === accountCode ? sum + parseDecimal(item.debit) - parseDecimal(item.credit) : sum, 0));
  return (
    <DrawerModal open variant="drawer" width="md" testId="schedule-f-entries" onClose={onClose}
      title={accountName || accountCode} subtitle={`Schedule F · Line ${line} · ${basis === "cash" ? "Cash" : "Accrual"} · ${formatMoney(amount)}`}>
      {entries.isError ? <p role="alert">Couldn’t load the journal. <button className="btn-link" onClick={() => void entries.refetch()}>Try again</button></p>
        : entries.isLoading ? <p>Loading entries…</p> : <>
          <p className="cell-muted">
            General ledger · {rows.length < total ? `Newest ${rows.length} of ${total} entries` : countOf(total, "entry", "entries")}
            {rows.length === total && Math.abs(ledger - Math.abs(amount)) > 0.005 && ` · ${formatMoney(ledger)} posted`}
          </p>
          {rows.map((entry) => <PostedEntry key={entry.id} entry={entry} account={accountCode} />)}
        </>}
    </DrawerModal>
  );
}
