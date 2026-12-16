import rules from "../../../../../crates/erp-core/calendars.json";
import type { PlantRecord } from "../../types/domain";

export function plantCalendar(plant?: Pick<PlantRecord, "calendar_code" | "country_iso2">) {
  const code = plant?.calendar_code?.trim().toUpperCase() ?? "";
  const country = plant?.country_iso2?.trim().toUpperCase() || code.split(/[-_]/)[0];
  const days = rules.seven_day_codes.some(c => code.includes(c)) ? 7 :
    rules.six_day_codes.some(c => code.includes(c)) ? 6 : 5;
  const dates = rules.holidays[country as keyof typeof rules.holidays] ?? [];
  const closed = new Set(days === 7 ? [] : dates.map(([month, day]) => 100 * month + day));
  const week = days === 7 ? "Every day" : days === 6 ? "Mon–Sat" : "Mon–Fri";
  const label = !plant ? "Mon–Fri assumed" : closed.size ? week + " · " + country + " calendar" : week;

  function open(date: Date) {
    return (date.getUTCDay() || 7) <= days && !closed.has(100 * (date.getUTCMonth() + 1) + date.getUTCDate());
  }
  function shift(iso: string, count: number, direction: 1 | -1 = 1) {
    if (!Number.isSafeInteger(count) || count < 0 || count > 36500) throw new Error("Check the plant lead time.");
    const date = new Date(iso + "T00:00:00Z");
    if (Number.isNaN(date.valueOf())) throw new Error("Check the material dates.");
    const move = () => date.setUTCDate(date.getUTCDate() + direction);
    while (!open(date)) move();
    while (count > 0) {
      move();
      if (open(date)) count--;
    }
    return date.toISOString().slice(0, 10);
  }
  return { label, shift };
}
