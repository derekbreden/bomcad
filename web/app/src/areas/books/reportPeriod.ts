import { useMemo, useState } from "react";
import { formatShortDate, todayIsoDate } from "../../lib/format";

interface Dates {
  from: string;
  to: string;
}

type Period = "ytd" | "all" | number | Dates;

function key(tenant: string) {
  return `bomcad.books.reportPeriod.${tenant}`;
}

function validDate(value: unknown): value is string {
  if (typeof value !== "string" || !/^\d{4}-\d\d-\d\d$/.test(value)) return false;
  const date = new Date(value);
  return Number.isFinite(date.valueOf()) && date.toISOString().startsWith(value);
}

function readPeriod(tenant: string): Period | undefined {
  try {
    const value = JSON.parse(localStorage.getItem(key(tenant)) ?? "null");
    if (value === "all" || value === "ytd") return value;
    if (Number.isInteger(value) && value >= 1000 && value <= 9999) return value;
    if (validDate(value?.from) && validDate(value?.to) && value.from <= value.to) return value;
  } catch {
    return undefined;
  }
}

function storePeriod(tenant: string, period: Period) {
  try {
    localStorage.setItem(key(tenant), JSON.stringify(period));
  } catch {
    // A private browser can keep the choice only while Reports is open.
  }
}

export function rememberAnnualPosting(tenant: string, postingDate: string) {
  if (!validDate(postingDate)) return;
  if (readPeriod(tenant) === undefined) storePeriod(tenant, Number(postingDate.slice(0, 4)));
  try {
    sessionStorage.setItem(`${key(tenant)}.depreciation`, postingDate);
  } catch {
    return;
  }
}

export function formatReportDates({ from, to }: Dates) {
  return `${formatShortDate(from, from.slice(0, 4) !== to.slice(0, 4))} – ${formatShortDate(to, true)}`;
}

export function useReportPeriod(tenant: string, annual: boolean) {
  const today = todayIsoDate();
  const year = Number(today.slice(0, 4));
  const [choices, setChoices] = useState<Record<string, Period>>({});
  const [draft, setDraft] = useState<(Dates & { tenant: string }) | null>(null);
  const saved = useMemo(() => readPeriod(tenant), [tenant]);
  const postingDate = useMemo(() => {
    try {
      const date = sessionStorage.getItem(`${key(tenant)}.depreciation`);
      return validDate(date) ? date : undefined;
    } catch {
      return undefined;
    }
  }, [tenant]);
  const period = choices[tenant] ?? saved ?? (annual ? year : "ytd");
  const dates = typeof period === "number" ? { from: `${period}-01-01`, to: `${period}-12-31` }
    : period === "ytd" ? { from: `${year}-01-01`, to: today }
    : period === "all" ? { from: "2000-01-01", to: postingDate && postingDate > today ? postingDate : today }
    : period;
  const select = (next: Period) => {
    storePeriod(tenant, next);
    setChoices((current) => ({ ...current, [tenant]: next }));
    setDraft(null);
  };
  const inputs = draft?.tenant === tenant ? draft : dates;
  const edit = (change: Partial<Dates>) => {
    const { from, to } = { ...inputs, ...change };
    if (validDate(from) && validDate(to) && from <= to) select({ from, to });
    else setDraft({ from, to, tenant });
  };
  return {
    period, dates, inputs, select, edit, cancelEdit: () => setDraft(null),
    invalid: draft?.tenant === tenant,
    excludedPosting: postingDate && (postingDate < dates.from || postingDate > dates.to) ? postingDate : undefined,
  };
}
