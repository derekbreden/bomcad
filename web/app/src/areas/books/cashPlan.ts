import { currencyMinorUnits } from "../../lib/format";

export interface CashMovement {
  id: string;
  kind: "bill" | "invoice" | "posted" | "plan";
  label: string;
  reference: string;
  date: string;
  amount: string;
}

export interface CashSchedule {
  as_of: string;
  through: string;
  currency: string;
  opening: string;
  entries: CashMovement[];
}

export type PlannedItem = CashMovement & { every: 0 | 7 | 14; end: string };
export type CashPlan = {
  timing: Record<string, { date: string | null; original: string }>;
  items: PlannedItem[];
  reserve: string;
};

export const emptyPlan = (): CashPlan => ({ timing: {}, items: [], reserve: "0" });

export function dayPlus(date: string, days: number) {
  const d = new Date(date + "T00:00:00Z");
  d.setUTCDate(d.getUTCDate() + days);
  return d.toISOString().slice(0, 10);
}

function daysFrom(start: string, date: string) {
  return Math.round((Date.parse(date) - Date.parse(start)) / 86400000);
}

export function movementKey(m: CashMovement) {
  return m.kind + ":" + m.id;
}

export function units(text: string, currency: string) {
  const scale = currencyMinorUnits(currency);
  const match = /^(-?)(\d+)(?:\.(\d*))?$/.exec(text.trim());
  if (!match || /[1-9]/.test((match[3] || "").slice(scale))) return NaN;
  const n = Number(match[1] + match[2] + (match[3] || "").slice(0, scale).padEnd(scale, "0"));
  return Number.isSafeInteger(n) ? n : NaN;
}

export function scheduleRows(schedule: CashSchedule, plan: CashPlan, collectionDelay = 0) {
  const { as_of: today, through, currency } = schedule;
  const resolve = (m: CashMovement) => {
    const change = plan.timing[movementKey(m)];
    const late = m.date < today;
    const expected = !late ? m.date : m.kind === "invoice" ? null : today;
    const proposed = change && change.original === m.date ? change.date : expected;
    let chosen = proposed && proposed < today ? expected : proposed;
    if (chosen && collectionDelay && m.kind === "invoice") {
      const delayed = dayPlus(chosen, collectionDelay);
      chosen = delayed <= through ? delayed : null;
    }
    return { ...m, expected, chosen, key: movementKey(m), value: units(m.amount, currency) };
  };
  const rows = schedule.entries.map(resolve);
  for (const item of plan.items) {
    const from = item.every ? Math.max(0, Math.ceil(daysFrom(item.date, today) / item.every)) : 0;
    for (let i = from; i <= from + 13; i++) {
      const date = dayPlus(item.date, item.every * i);
      if (date > through || date > item.end) break;
      if (date >= today) {
        const entry = resolve({ ...item, date });
        rows.push({ ...entry, expected: null, key: entry.key + ":" + i });
      }
      if (!item.every) break;
    }
  }
  return rows.sort((a, b) => (a.chosen || "z").localeCompare(b.chosen || "z") ||
    a.value - b.value || a.label.localeCompare(b.label));
}

export type CashRow = ReturnType<typeof scheduleRows>[number];

export function cashProjection(schedule: CashSchedule, plan: CashPlan, collectionDelay = 0) {
  const rows = scheduleRows(schedule, plan, collectionDelay);
  const opening = units(schedule.opening, schedule.currency);
  const floor = units(plan.reserve, schedule.currency);
  let current = opening;
  let baseline = opening;
  const days = Array.from({ length: daysFrom(schedule.as_of, schedule.through) + 1 }, (_, i) => ({
    date: dayPlus(schedule.as_of, i), credit: 0, debit: 0, expected: 0, closing: 0, baseline: 0,
  }));
  for (const row of rows) {
    if (row.expected) {
      const day = days[daysFrom(schedule.as_of, row.expected)];
      if (day) day.expected += row.value;
    }
    if (row.chosen) {
      const day = days[daysFrom(schedule.as_of, row.chosen)];
      if (day) day[row.value < 0 ? "debit" : "credit"] += row.value;
    }
  }
  for (const d of days) {
    d.closing = current += d.credit + d.debit;
    d.baseline = baseline += d.expected;
    if (![current, baseline, floor, d.credit, d.debit].every(Number.isSafeInteger)) return null;
  }
  const low = days.reduce((a, b) => b.closing < a.closing ? b : a);
  const first = days.find(d => d.closing < floor);
  const weeks = [];
  for (let i = 0; i < days.length; i += 7) {
    const slice = days.slice(i, i + 7);
    const last = slice[slice.length - 1];
    weeks.push({
      from: slice[0].date, to: last.date, closing: last.closing, baseline: last.baseline,
      low: slice.reduce((a, b) => b.closing < a.closing ? b : a),
      credit: slice.reduce((sum, d) => sum + d.credit, 0),
      debit: slice.reduce((sum, d) => sum + d.debit, 0),
    });
  }
  return { days, weeks, opening, first, low, floor, rows };
}

export type Projection = NonNullable<ReturnType<typeof cashProjection>>;

export function purchaseWindow(projection: Projection, amount: number, date: string, deposit = 0) {
  const { days, floor } = projection;
  const selected = days.findIndex(day => day.date === date);
  if (selected < 0 || !Number.isSafeInteger(amount) || amount <= 0 ||
    !Number.isSafeInteger(deposit) || deposit < 0 || deposit >= amount || floor < 0) return null;
  let from: string | undefined;
  for (let i = days.length - 1; i >= 0; i--) {
    if (days[i].closing - amount < floor) break;
    from = days[i].date;
  }
  const after = days.slice(selected).reduce((a, b) => b.closing < a.closing ? b : a);
  const prior = days.find(d => d.closing - deposit < floor);
  const before = prior && prior.date < date ? prior : undefined;
  const closing = after.closing - amount;
  const gap = Math.max(0, floor - closing);
  if (![closing, gap, ...(prior ? [prior.closing - deposit] : [])].every(Number.isSafeInteger)) return null;
  return { from: prior ? undefined : from, before, low: after.date, closing, gap, prior };
}

export function orchardSchedule(opening: string): CashSchedule {
  const as_of = "2026-12-15";
  const entries: CashMovement[] = [
    ["2026-12-18", "Harvest crew", "PAY-18", "-8250.00"],
    ["2026-12-21", "Oak Valley Grain", "INV-411", "28000.00"],
    ["2026-12-22", "Prairie Seed", "B-280", "-34500.00"],
    ["2026-12-23", "Combine parts", "B-284", "-19500.00"],
    ["2026-12-29", "Winter storage", "B-310", "-2400.00"],
    ["2027-01-07", "Grove Market", "INV-412", "9600.00"],
    ["2027-01-12", "Farm insurance", "B-383", "-3200.00"],
    ["2027-01-24", "Field equipment", "B-401", "-17700.00"],
    ["2027-02-09", "Prairie Milling", "INV-422", "22500.00"],
    ["2027-02-18", "Fertilizer", "B-433", "-15500.00"],
    ["2027-03-02", "Cedar Mill", "INV-430", "17950.00"],
    ["2027-03-08", "Fuel delivery", "B-479", "-6700.00"],
  ].map(([date, label, reference, amount]) => ({
    date, label, reference, amount, id: reference, kind: amount.startsWith("-") ? "bill" : "invoice",
  }));
  return { as_of, through: dayPlus(as_of, 90), opening, currency: "USD", entries };
}
