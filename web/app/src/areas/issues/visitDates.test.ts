import { expect, it } from "vitest";
import { todayIsoDate } from "../../lib/format";
import { dayAfter, visitDates } from "./visitDates";
import { readyToInvoice } from "./work";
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
  const early = board.schedule({ ...input, customer: undefined, customer_id: late.customer_id, property_id: late.property_id, start_time: "07:00:00", repeat: { cadence: "weekly", count: 4 } });
  const onDay = (day: string) => board.jobs().filter(job => job.visit.visit_date === day).map(job => job.visit.visit_id);
  const ids = [early.visit_id, late.visit_id];
  expect(onDay(input.visit_date)).toEqual(ids);
  expect(() => board.move(ids, input.visit_date, "2029-03-21")).toThrow(/already has this visit/);
  const conflict = board.schedule({ ...input, name: "East windows", customer: "Murray", visit_date: "2029-03-17" });
  expect(() => board.move(ids, input.visit_date, conflict.visit_date))
    .toThrow(`West is already booked at 9:00 AM on 2029-03-17 for East windows (job ${conflict.visit_id}). Choose another time or crew for Storefront (job ${late.visit_id}).`);
  expect(onDay(input.visit_date)).toEqual(ids);
  board.move(ids, input.visit_date, "2029-03-15");
  expect(onDay("2029-03-15")).toEqual(ids);
  expect(onDay("2029-04-04")).toHaveLength(1);
  expect(() => board.move(ids, input.visit_date, "2029-03-16")).toThrow();
});

it("keeps a no-charge walk-through out of the sample invoices", () => {
  const board = browserWork();
  const booking = { source: "job" as const, name: "Garage estimate", customer: "June Moreno", visit_date: "2024-02-29" };
  for (const price of ["", "-1"]) expect(() => board.schedule({ ...booking, price })).toThrow();
  const { visit_id } = board.schedule({ ...booking, price: "0" });
  board.complete(visit_id);
  expect(board.jobs().find(j => j.visit.visit_id === visit_id)?.total).toBe("0.00");
  expect(() => board.invoice(visit_id, booking.visit_date)).toThrow();
  expect(board.invoices()).toHaveLength(0);
});

it("bills a completed visit once and keeps each payment with its own invoice", () => {
  const board = browserWork();
  const { visit_id: job } = board.schedule({
    source: "job", name: "Storefront", customer: "Casa Verde", price: "240.00", visit_date: "2024-02-29",
  });
  expect(() => board.invoice(job, "2024-03-01")).toThrow();
  board.complete(job);
  expect(() => board.invoice(job, "2024-02-28")).toThrow();
  const id = board.invoice(job, "2024-02-29").invoices[0].invoice_id;
  expect(board.jobs().find(j => j.visit.visit_id === job)?.visit.billed_invoice_id).toBe(id);
  expect(() => board.invoice(job, "2024-02-29")).toThrow();
  expect(() => board.collect(id, "2024-02-28", "99")).toThrow();
  board.collect(id, "2024-03-01", "99.99");
  expect(board.invoices()).toMatchObject([{ status: "open", open_amount: "140.01" }]);
  expect(() => board.collect(id, "2024-03-01", "140.02")).toThrow();
  board.collect(id, "2024-03-04", "140.01");
  expect(board.invoices()).toMatchObject([{ status: "paid", open_amount: "0.00",
    payments: [{ date: "2024-03-01", amount: "99.99" }, { date: "2024-03-04", amount: "140.01" }] }]);
  expect(browserWork().invoices()).toEqual([]);
});

it("keeps the chosen address and payment terms when one customer books another job", () => {
  const board = browserWork();
  const work = { source: "job", name: "Kitchen lights", customer: "Jo Palmer", price: "95", visit_date: todayIsoDate() } as const;
  const home = board.schedule({ ...work, location: "26 Oak", payment_terms_days: 0 });
  expect(() => board.schedule({ ...work, customer: "  JO   palmer" })).toThrow(/existing customers/);
  const visit = board.schedule({ ...work, customer: undefined, customer_id: home.customer_id, location: "47 Pine" });
  expect(board.customers().filter(c => c.name === "Jo Palmer")).toHaveLength(1);
  expect(board.jobs().find(job => job.visit.visit_id === visit.visit_id)).toMatchObject({ location: "47 Pine", terms_days: 0 });
  board.complete(visit.visit_id);
  board.invoice(visit.visit_id, visit.visit_date);
  expect(board.invoices()).toMatchObject([{ customer_id: home.customer_id, due_date: visit.visit_date }]);
});

it("changes one crew assignment without moving the rest of the booking", () => {
  const board = browserWork();
  const day = "2029-04-02";
  const visit = board.schedule({ source: "job", customer: "Hillside", name: "Steeple", crew_id: "West",
    phone: "402-555-0132", crew_instructions: "Bell tower entrance", notes: "Office copy",
    price: "85", visit_date: day, start_time: "09:00:00", repeat: { cadence: "weekly", count: 3 } });
  const series = () => board.jobs().filter(job => job.visit.route_id === visit.route_id).map(job => job.visit);
  expect(() => board.move([visit.visit_id], day, "2029-04-09", { crew_id: "East", start_time: "09:00:00" })).toThrow(/already has this visit/);
  board.move([visit.visit_id], day, day, { crew_id: "East", start_time: "07:45:00", crew_instructions: "Use the loading dock" });
  expect(series().map(v => [v.crew_id, v.appointment?.start_time])).toEqual([
    ["East", "07:45:00"], ["West", "09:00:00"], ["West", "09:00:00"],
  ]);
  expect(board.customers().find(c => c.customer_id === visit.customer_id)?.phone).toBe("402-555-0132");
  expect(series().map(v => v.appointment?.crew_instructions)).toEqual(["Use the loading dock", "Bell tower entrance", "Bell tower entrance"]);
  expect(series().map(v => v.notes)).toEqual(["Office copy", "Office copy", "Office copy"]);
});

it("starts Sparkline with four completed visits and keeps the next visits separate", () => {
  const board = browserWork();
  const queue = () => board.jobs().filter(j => j.visit.status === "completed" && !j.visit.billed_invoice_id);
  expect(queue().map(j => j.total)).toEqual(["340.00", "85.00", "220.00", "75.00"]);
  const oakridge = board.jobs().filter(j => j.customer === "Oakridge Dental Plaza");
  expect(oakridge.map(j => j.visit.status)).toEqual(["scheduled", "completed"]);
  const [next, finished] = oakridge.map(j => j.visit);
  expect(next.route_id).toBe(finished.route_id);
  expect(next.visit_date).toBe(dayAfter(finished.visit_date, 7));
  expect(() => board.invoice(next.visit_id, todayIsoDate())).toThrow();
  board.invoice(finished.visit_id, todayIsoDate());
  expect(queue().map(j => j.total)).toEqual(["340.00", "85.00", "75.00"]);
  expect(board.invoices()).toMatchObject([{ customer_name: "Oakridge Dental Plaza", total: "220.00" }]);
});

it("keeps an early or duplicate booking out of drafts and allows a second stop", () => {
  const board = browserWork();
  const today = todayIsoDate();
  const visit = board.schedule({ source: "job", customer: "June’s", name: "Exterior", crew_id: "East",
    price: "85", visit_date: dayAfter(today, 7), start_time: "06:30:00" });
  expect(() => board.complete(visit.visit_id)).toThrow(/future/);
  board.move([visit.visit_id], visit.visit_date, today);
  board.complete(visit.visit_id);
  const again = { source: "route", route_id: visit.route_id, visit_date: today, start_time: visit.appointment?.start_time } as const;
  expect(() => board.schedule(again)).toThrow(/already has this visit/);
  expect(() => board.schedule({ ...again, crew_id: "West" })).toThrow(/already has this visit/);
  const later = board.schedule({ ...again, start_time: "14:00:00" });
  expect(board.jobs().some(j => j.visit.visit_id === later.visit_id && j.visit.status === "scheduled")).toBe(true);
  expect(board.jobs().filter(j => j.visit.route_id === visit.route_id && j.visit.status === "completed")
    .map(j => j.visit.visit_id)).toEqual([visit.visit_id]);
});

it("keeps a moved installation with its sold hours, location and single invoice in Sales", () => {
  const board = browserWork("enterprise_mfg");
  expect(board.jobs()).toEqual([]);
  const sale = {
    line: { order_id: "SO-82", line_no: 20, unit: "hr" }, customerId: "JUNE", customer: "June Moreno",
    description: "Installation", terms: 0, quantity: "8", rate: "95", currency: "USD",
  };
  const day = todayIsoDate();
  const input = {
    source: "job", name: sale.description, customer_id: sale.customerId, sales_line: sale.line,
    price: "760", visit_date: dayAfter(day, 1), crew_id: "East crew", crew_instructions: "Use the side gate",
    location: "Shop", notes: "Confirm overtime", start_time: "09:00:00",
  } as const;
  const visit = board.schedule(input, sale);
  expect(() => board.schedule(input, sale)).toThrow(/booked visit/);
  expect(() => board.invoice(visit.visit_id, day)).toThrow();
  board.move([visit.visit_id], input.visit_date, day, { crew_id: "West crew", start_time: "09:15:00" });
  board.complete(visit.visit_id);
  const [job] = board.jobs();
  expect(job).toMatchObject({
    name: sale.description, customer: sale.customer, location: "Shop", subtotal: "760.00", terms_days: 0,
    lines: [{ unit_price: "95", quantity: "8" }],
    visit: { crew_id: "West crew", status: "completed", notes: "Confirm overtime",
      appointment: { start_time: "09:15:00", sales_line: sale.line, crew_instructions: "Use the side gate" } },
  });
  expect(readyToInvoice(job)).toBe(false);
  expect(() => board.invoice(visit.visit_id, day)).toThrow();
  expect(board.invoices()).toEqual([]);
});
