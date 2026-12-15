import { expect, it } from "vitest";
import { visitDates } from "./visitDates";
import { browserWork } from "./sampleWork";

it("uses the original day rather than accumulating a February adjustment", () => {
  expect(visitDates("2028-01-31", { cadence: "monthly", count: 3 }))
    .toEqual(["2028-01-31", "2028-02-29", "2028-03-31"]);
  expect(visitDates("2028-12-31", { cadence: "biweekly", count: 2 }))
    .toEqual(["2028-12-31", "2029-01-14"]);
});

it("keeps recurring visits in time order and moves a crew together or leaves its day intact", () => {
  const board = browserWork();
  const input = { source: "job", name: "Storefront", customer: "Casa Verde", price: "240",
    visit_date: "2029-03-14", crew_id: "West", start_time: "09:00:00" } as const;
  const late = board.schedule(input);
  const early = board.schedule({ ...input, start_time: "07:00:00", repeat: { cadence: "weekly", count: 4 } });
  const onDay = (day: string) => board.jobs().filter(job => job.visit.visit_date === day).map(job => job.visit.visit_id);
  const ids = [early.visit_id, late.visit_id];
  expect(onDay(input.visit_date)).toEqual(ids);
  expect(() => board.move(ids, input.visit_date, "2029-03-21")).toThrow(/slot/);
  expect(onDay(input.visit_date)).toEqual(ids);
  board.move(ids, input.visit_date, "2029-03-15");
  expect(onDay("2029-03-15")).toEqual(ids);
  expect(onDay("2029-04-04")).toHaveLength(1);
  expect(() => board.move(ids, input.visit_date, "2029-03-16")).toThrow();
});

it("bills a completed visit once and keeps each payment with its own invoice", () => {
  const board = browserWork();
  const { visit_id: job } = board.schedule({
    source: "job", name: "Storefront", customer: "Casa Verde", price: "240.00", visit_date: "2028-02-29",
  });
  expect(() => board.invoice(job, "2028-03-01")).toThrow();
  board.complete(job);
  expect(() => board.invoice(job, "2028-02-28")).toThrow();
  const id = board.invoice(job, "2028-02-29").invoices[0].invoice_id;
  expect(board.jobs().find(j => j.visit.visit_id === job)?.visit.billed_invoice_id).toBe(id);
  expect(() => board.invoice(job, "2028-02-29")).toThrow();
  expect(() => board.collect(id, "2028-02-28", "99")).toThrow();
  board.collect(id, "2028-03-01", "99.99");
  expect(board.invoices()).toMatchObject([{ status: "open", open_amount: "140.01" }]);
  expect(() => board.collect(id, "2028-03-01", "140.02")).toThrow();
  board.collect(id, "2028-03-04", "140.01");
  expect(board.invoices()).toMatchObject([{ status: "paid", open_amount: "0.00",
    payments: [{ date: "2028-03-01", amount: "99.99" }, { date: "2028-03-04", amount: "140.01" }] }]);
  expect(browserWork().invoices()).toEqual([]);
});
