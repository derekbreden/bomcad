import { describe, expect, it } from "vitest";
import { cashProjection, dayPlus, emptyPlan, orchardSchedule, purchaseWindow, units, type CashSchedule } from "./cashPlan";

describe("cash timing", () => {
  it("waits for every later close to cover a purchase, including payroll and a delayed collection", () => {
    const schedule: CashSchedule = {
      as_of: "2026-12-15", through: "2027-03-15", opening: "6500", currency: "USD",
      entries: [
        { kind: "invoice", id: "a", label: "Shop", reference: "1", amount: "1100", date: "2026-12-29" },
        { kind: "posted", id: "b", label: "Bonus", reference: "2", amount: "75", date: "2027-01-01" },
        { kind: "invoice", id: "c", label: "Field", reference: "3", amount: "1200", date: "2027-03-06" },
      ],
    };
    const plan = emptyPlan();
    plan.items.push({ kind: "plan", id: "pay", label: "Payroll", reference: "", date: "2026-12-16",
      amount: "-1800.00", end: "2026-12-16", every: 0 });
    plan.reserve = "1000";
    const current = cashProjection(schedule, plan)!;
    expect(purchaseWindow(current, 480000, schedule.as_of)).toMatchObject({
      from: "2026-12-29", gap: 110000, low: "2026-12-16", closing: -10000,
    });
    expect(purchaseWindow(current, 480000, "2026-12-29", 370000)).toMatchObject({ gap: 0, closing: 100000 });
    expect(purchaseWindow(current, 480000, "2026-12-29", 370001)).toMatchObject({
      from: undefined, before: { date: "2026-12-16" },
    });
    const delayed = cashProjection(schedule, plan, 14)!;
    expect(purchaseWindow(delayed, 480000, "2026-12-29")?.from).toBe("2027-01-12");
    expect(delayed.days.at(-1)?.closing).toBe(587500);
    expect(purchaseWindow(delayed, 490000, "2027-01-12")?.from).toBeUndefined();
    expect(purchaseWindow(delayed, 480000, "2026-12-14")).toBeNull();
    expect(purchaseWindow(delayed, 480000, "2026-12-15", 480000)).toBeNull();
    expect(delayed.days.map(d => d.baseline)).toEqual(current.days.map(d => d.baseline));
    expect(plan.timing).toEqual({});
  });
  it("keeps cents through a late collection, a year boundary and a different parts date", () => {
    const schedule = orchardSchedule("58754.05");
    const plan = emptyPlan();
    expect(cashProjection(schedule, plan)?.first).toBeUndefined();
    plan.timing["invoice:INV-411"] = { original: "2026-12-21", date: "2027-01-04" };
    const late = cashProjection(schedule, plan)!;
    expect(late.weeks).toHaveLength(13);
    expect(late.first).toMatchObject({ date: "2026-12-23", closing: -349595 });
    expect(late.low).toMatchObject({ date: "2026-12-29", closing: -589595 });
    plan.timing["bill:B-284"] = { original: "2026-12-23", date: "2027-01-07" };
    const moved = cashProjection(schedule, plan)!;
    expect(moved.first).toBeUndefined();
    expect(moved.low.closing).toBe(1080405);
    expect(moved.days.map(d => d.baseline)).toEqual(late.days.map(d => d.baseline));
  });

  it("counts past bills now, waits for a collection date, and retires an override after a due date changes", () => {
    const schedule: CashSchedule = {
      as_of: "2026-12-15", through: "2027-03-15", opening: "75", currency: "USD",
      entries: [
        { kind: "bill", id: "4", date: "2026-11-01", amount: "-150", reference: "4", label: "Parts" },
        { kind: "invoice", id: "4", date: "2026-11-01", amount: "180", reference: "4", label: "Repair" },
      ],
    };
    const plan = emptyPlan();
    expect(cashProjection(schedule, plan)?.days[0].closing).toBe(-7500);
    plan.timing["invoice:4"] = { original: "2026-11-01", date: "2026-12-15" };
    expect(cashProjection(schedule, plan)?.days[0].closing).toBe(10500);
    schedule.entries[1].date = "2026-12-27";
    expect(cashProjection(schedule, plan)?.days[0].closing).toBe(-7500);
  });

  it("shows a midweek shortage even when the week ends positive", () => {
    const schedule: CashSchedule = {
      as_of: "2027-03-11", through: dayPlus("2027-03-11", 90), opening: "500.30", currency: "USD",
      entries: [{ kind: "posted", id: "1", date: "2027-03-14", amount: "950.25", reference: "1", label: "Rent" }],
    };
    const plan = emptyPlan();
    plan.reserve = "100";
    plan.items.push({ id: "pay", kind: "plan", date: "2027-02-26", end: "2027-03-26", every: 14,
      label: "Friday payroll", amount: "-410.01", reference: "" });
    const p = cashProjection(schedule, plan)!;
    expect(p.rows.map(r => r.chosen)).toEqual(["2027-03-12", "2027-03-14", "2027-03-26"]);
    expect(p.weeks[0].closing).toBe(104054);
    expect(p.first).toMatchObject({ date: "2027-03-12", closing: 9029 });
    expect(p.weeks[0].low).toEqual(p.first);
  });

  it("does not round planning inputs or manufacture zero from missing data", () => {
    expect(units("75.131", "USD")).toBeNaN();
    expect(units("75.131", "BHD")).toBe(75131);
    expect(units("55.0", "JPY")).toBe(55);
    expect(units("-2.03", "USD")).toBe(-203);
    expect(units("", "USD")).toBeNaN();
    expect(cashProjection(orchardSchedule("invalid"), emptyPlan())).toBeNull();
  });
});
