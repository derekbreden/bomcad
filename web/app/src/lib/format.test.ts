import { afterEach, expect, it, vi } from "vitest";
import { formatLocalTimestamp, formatShortDate, todayIsoDate } from "./format";

afterEach(() => vi.useRealTimers());

it("keeps a calendar date fixed and only adds a clock to an instant", () => {
  expect(formatLocalTimestamp("2026-12-15")).toBe("Dec 15, 2026");
  expect(formatShortDate("2026-12-15")).toBe("Dec 15");
  expect(formatLocalTimestamp(null)).toBe("—");
  expect(formatLocalTimestamp("unknown")).toBe("unknown");
});

it("shows the local day, time and zone for the same event with different offsets", () => {
  const stamp = "2026-12-16T01:13:47Z";
  expect(formatLocalTimestamp(stamp)).toBe(formatLocalTimestamp("2026-12-15T19:13:47-06:00"));
  const evening = new Date(2026, 11, 15, 19, 13, 47);
  const iso = evening.toISOString();
  const zone = new Intl.DateTimeFormat("en-US", { timeZoneName: "short" }).formatToParts(evening)
    .find((p) => p.type === "timeZoneName")?.value;
  expect(formatShortDate(iso)).toBe("Dec 15");
  expect(formatLocalTimestamp(iso)).toBe(`Dec 15, 2026 · 7:13 PM ${zone}`);
  expect(formatLocalTimestamp(iso, true)).toBe(`Dec 15, 2026 · 7:13:47 PM ${zone}`);
});

it("counts local days across the spring clock change and the end of the year", () => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date(2026, 2, 7, 23, 30));
  expect(todayIsoDate(1)).toBe("2026-03-08");
  vi.setSystemTime(new Date(2026, 11, 31, 19, 13));
  expect(todayIsoDate()).toBe("2026-12-31");
  expect(todayIsoDate(14)).toBe("2027-01-14");
});
