import { test, expect } from "@playwright/test";
import { startLiveBomcadServer, attachLiveAuditor } from "./helpers/liveServer";
import { formatShortDate, todayIsoDate } from "../src/lib/format";
import { dayAfter } from "../src/areas/issues/visitDates";
import type { Job, Visit } from "../src/areas/issues/work";

test("Friday billing and the crew use the same booked stop as the job draft", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const auditor = attachLiveAuditor(page);
    const tenant = "clear-river";
    await server.createTenant({ slug: tenant, company_code: "RIVR", business_profile: "local_service", legal_name: "Clear River Window Cleaning" });
    const service = <T,>(op: string, body = {}) => server.apiFetch<T>(`/tenants/${tenant}/books/op/books.service.${op}`, { method: "POST", body });
    const today = todayIsoDate();
    const first = dayAfter(today, -7);
    const firstLabel = formatShortDate(first, first.slice(0, 4) !== today.slice(0, 4));
    const name = "Storefront windows inside and out";
    const customer = "Juniper Diner";
    const booked = await service<Visit>("visits.schedule", {
      source: "job", customer, location: "18 Example Plaza, Suite 10", name, payment_terms_days: 0,
      price: "85.00", crew_id: "Crew 1", start_time: "06:00:00", visit_date: first,
      notes: "Ask Rosa at the side door. Out before 7.", repeat: { cadence: "weekly", count: 2 },
    });
    const jobs = () => service<Job[]>("jobs.list");
    for (const { visit } of await jobs()) await service("visits.complete", { visit_id: visit.visit_id });
    await service("routes.upsert", {
      customer_id: booked.customer_id, property_id: booked.property_id, name, price: "85", route_id: "weekly",
      cadence: "weekly", start_date: first, day_of_week: 2, assigned_crew_id: "Crew 1",
    });
    await server.authenticatePage(page, `#${tenant}/books/money-in`);
    const main = page.getByRole("main");
    const tab = (name: string) => main.getByRole("button", { name, exact: true });
    await expect(tab("Bill 2 visits")).toBeVisible();
    await expect(main).toContainText("2 visits · $170.00");
    await tab("Field visits").click();
    await page.locator("#visit-date").fill(first);
    await page.locator("#visit-route").selectOption("weekly");
    await expect(main.getByRole("button", { name: "Record Visit" })).toHaveCount(0);
    await main.getByRole("button", { name: /Add details/ }).click();
    await expect(main).toContainText("Ask Rosa at the side door.");
    await page.locator("#visit-notes").fill("Rosa let us in at 6. Crew 1 left at 6:40, interior and exterior done.");
    await page.locator("#visit-mins").fill("40");
    await page.getByLabel("Mileage").fill("3.5");
    await expect(page.getByLabel("Save attachment as")).toHaveValue("visit_proof");
    await page.screenshot({ path: info.outputPath("crew.png") });
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(page.locator("#visit-notes")).toBeVisible();
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await page.screenshot({ path: info.outputPath("crew-phone.png") });
    const [saved] = await Promise.all([page.waitForResponse(res => res.url().endsWith("books.service.visits.record")), tab("Save crew details").click()]);
    expect(saved.ok()).toBeTruthy();
    expect(saved.request().postDataJSON().visit_id).toBe(booked.visit_id);
    const visits = await jobs();
    expect(visits).toHaveLength(2);
    const log = visits.find(j => j.visit.visit_id === booked.visit_id)!;
    expect(log.visit.notes).toContain("Ask Rosa");
    expect(log.visit.notes).toContain("6:40");
    expect(log.visit.duration_minutes).toBe(40);
    expect(log.visit.appointment?.start_time).toBe("06:00:00");
    await page.setViewportSize({ width: 1440, height: 900 });
    await tab("Friday billing").click();
    await expect(tab("Bill 2 visits")).toBeVisible();
    const other = main.getByRole("checkbox", { name: `Include ${customer} · ${formatShortDate(today)}`, exact: false });
    await other.uncheck();
    await page.setViewportSize({ width: 390, height: 844 });
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await page.screenshot({ path: info.outputPath("friday-phone.png") });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.screenshot({ path: info.outputPath("friday.png") });
    await tab("Bill 1 visit").click();
    const review = page.getByRole("dialog", { name: "Review 1 invoice" });
    await expect(review).toContainText(`${firstLabel} · 6:00 AM`);
    await expect(review).toContainText("Due on receipt");
    await expect(review).toContainText("$85.00");
    expect((await jobs()).every(j => !j.visit.billed_invoice_id)).toBe(true);
    await page.screenshot({ path: info.outputPath("invoice-review.png") });
    await review.getByRole("button", { name: "Post 1 invoice" }).click();
    await expect(review).toHaveCount(0);
    await expect(main.getByRole("row", { name: /Juniper Diner/ })).toContainText("$85.00");
    await expect(main.getByRole("button", { name: new RegExp(formatShortDate(today) + ".*Juniper Diner") })).toHaveCount(1);
    await expect(main.getByRole("button", { name: new RegExp(firstLabel + ".*Juniper Diner") })).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("posted.png") });
    const billed = (await jobs()).filter(j => j.visit.billed_invoice_id);
    expect(billed.map(j => j.visit.visit_id)).toEqual([booked.visit_id]);
    await expect(service("batch_invoice", {
      mode: "completed_visits", batch_id: "DRAFT", invoice_date: today, filter_ids: [booked.visit_id],
    })).rejects.toThrow(/already billed/);
    const profit = await service<{ total_revenue: string }>("profitability", { from: first, to: today });
    expect(Number(profit.total_revenue)).toBe(85);
    await tab("Routes and profit").click();
    await expect(main).toContainText("6:40");
    await expect(main).toContainText("Estimated crew cost");
    await expect(main).not.toContainText("%%");
    await page.screenshot({ path: info.outputPath("visit-history.png") });
    await auditor.assertClean(page);
  } finally {
    await server.stop();
  }
});

test("a free estimate is a completed job with no draft to post", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    await server.createTenant({ slug: "wire", legal_name: "Neighborhood Electric", business_profile: "local_service" });
    await server.authenticatePage(page, "#wire/work/jobs?day=" + todayIsoDate());
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    const name = "Garage estimate walk-through";
    await expect(button("List")).toBeVisible();
    await button("New job").click();
    const form = page.getByTestId("schedule-visit");
    await form.getByLabel("Job name").fill(name);
    await form.locator('input[name="customer"]').fill("June Moreno");
    await form.locator('input[name="location"]').fill("Garage · side door");
    await form.getByLabel("Assigned to").fill("Ray");
    await form.getByLabel("No charge").check();
    await expect(form.getByLabel("Agreed price per visit")).toHaveValue("0");
    await page.screenshot({ path: info.outputPath("booking.png") });
    await button("Schedule visit").click();
    await expect(page.getByRole("heading", { name })).toBeVisible();
    await button("Complete visit").click();
    await expect(button("All jobs")).toHaveAttribute("aria-pressed", "true");
    await expect(page.getByRole("heading", { name })).toBeVisible();
    await expect(button("Review draft")).toHaveCount(0);
    await expect(page.getByText("No charge").first()).toBeVisible();
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(page.getByText("Payment", { exact: true })).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("complete.png") });
    await page.locator(".work-back").click();
    await button("To invoice").click();
    await expect(page.getByText(name)).toHaveCount(0);
    await page.goto(server.url + "/#wire/books/money-in?tab=invoices");
    await expect(page.getByTestId("new-invoice-btn")).toBeVisible();
    await expect(page.getByText(name)).toHaveCount(0);
  } finally {
    await server.stop();
  }
});
