import { useMemo } from "react";
import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../../api/client";
import { formatMoney, formatShortDate, parseDecimal } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import {
  cleanCheckbookText,
  formatCheckbookRef,
  getHumanEntryDescription,
  type JournalEntryWithHumanDesc,
} from "./booksExportUtils";
import { SearchSelect, type SearchSelectOption } from "./SearchSelect";

export interface JournalEntrySelectProps {
  id: string;
  value: string;
  onChange: (entryId: string) => void;
  /** Ledger account whose entries are offered, such as a checking account. */
  account?: string;
  /** Entries on this date and for this amount are listed first. */
  nearDate?: string | null;
  nearAmount?: string | number | null;
  placeholder?: string;
  required?: boolean;
  testId?: string;
}

function entryAmount(entry: JournalEntryWithHumanDesc): number {
  return entry.account_delta !== undefined
    ? Math.abs(parseDecimal(entry.account_delta))
    : parseDecimal(entry.total_debit);
}

function dayNumber(iso: string | null | undefined): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})/.exec((iso ?? "").trim());
  return m ? Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3])) / 86_400_000 : null;
}

/** Chooses a posted entry from the books by payee, date, check number and amount. */
export function JournalEntrySelect({
  id,
  value,
  onChange,
  account,
  nearDate,
  nearAmount,
  placeholder = "Search by payee, date or amount…",
  required,
  testId,
}: JournalEntrySelectProps) {
  const { activeTenant, activeCompany, liveAuthenticated } = useAppState();

  const entriesQuery = useQuery({
    queryKey: ["journal-entry-choices", activeTenant, activeCompany, account ?? "all"],
    queryFn: () =>
      bomcadApi.getFinanceJournal(activeTenant, {
        company: activeCompany,
        ...(account ? { account } : {}),
        include_reversed: false,
        order: "desc",
        limit: 300,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const options = useMemo<SearchSelectOption[]>(() => {
    const entries = ((entriesQuery.data?.entries ?? []) as JournalEntryWithHumanDesc[]).filter(
      (e) => !e.is_reversed,
    );
    const targetDay = dayNumber(nearDate);
    const targetAmount = nearAmount === undefined || nearAmount === null ? null : parseDecimal(nearAmount);
    const ranked = entries
      .map((entry, order) => {
        const amountMatches =
          targetAmount !== null && Math.abs(entryAmount(entry) - targetAmount) < 0.005 ? 0 : 1;
        const day = dayNumber(entry.date);
        const distance = targetDay !== null && day !== null ? Math.abs(day - targetDay) : order;
        return { entry, amountMatches, distance };
      })
      .sort((a, b) => a.amountMatches - b.amountMatches || a.distance - b.distance);
    return ranked.map(({ entry }) => {
      const ref = formatCheckbookRef(entry.reference);
      return {
        value: entry.id,
        label: cleanCheckbookText(getHumanEntryDescription(entry)),
        detail: [formatShortDate(entry.date, true), ref === "—" ? null : ref].filter(Boolean).join(" · "),
        aside: formatMoney(entryAmount(entry)),
      };
    });
  }, [entriesQuery.data, nearDate, nearAmount]);

  return (
    <SearchSelect
      id={id}
      value={value}
      onChange={onChange}
      options={options}
      placeholder={entriesQuery.isLoading ? "Loading entries…" : placeholder}
      emptyText="No entries match"
      required={required}
      testId={testId}
    />
  );
}
