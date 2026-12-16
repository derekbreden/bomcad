import { test, expect } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";
import { todayIsoDate } from "../src/lib/format";
import { dayAfter } from "../src/areas/issues/visitDates";
import type { Visit } from "../src/areas/issues/work";

test("dispatch and billing reopen the selected work in each company", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const today = todayIsoDate();
    const tomorrow = dayAfter(today, 1);
    for (const slug of ["harbor", "summit"]) {
      await server.createTenant({ slug, company_code: "US01", legal_name: slug === "harbor" ? "Harbor Service" : "Summit Electric", business_profile: "local_service" });
    }
    const book = (customer: string, crew: string, day: string) =>
      server.apiFetch<Visit>("/tenants/harbor/books/op/books.service.visits.schedule", {
        method: "POST", body: {
          source: "job", customer, location: "21 Sample St", name: "Front window", payment_terms_days: 0,
          price: "45.00", crew_id: crew, start_time: "08:30:00", visit_date: day, notes: "See manager on arrival",
        },
      });
    await book("Bay Foods", "East", today);
    const second = await book("Pearl Cafe", "North & West", tomorrow);
    await server.apiFetch("/tenants/summit/books/op/books.invoices.create", {
      method: "POST", body: {
        invoice_id: "INV-204", date: today, customer_id: "HILL", customer_name: "Hill Bikes", confirmed: true,
        lines: [{ description: "New outlet", quantity: "1", unit_price: "85.00", is_service: true }],
      },
    });

    await server.authenticatePage(page, "#harbor/work/jobs");
    const company = page.getByRole("combobox", { name: "Company scope selector" });
    const job = page.locator(".work-detail");
    await page.getByRole("button", { name: /Pearl Cafe/ }).click();
    await expect(job).toContainText("Pearl Cafe");
    await page.screenshot({ path: info.outputPath("selected.png") });
    await page.goto(server.url);
    await expect(page.locator(".work-entry").first()).toBeVisible();
    await page.screenshot({ path: info.outputPath("reopened.png") });
    await expect(job).toContainText("Pearl Cafe");
    expect(page.url()).toContain(encodeURIComponent(second.visit_id));

    await page.getByRole("button", { name: "Calendar", exact: true }).click();
    const crew = page.getByLabel("Filter by crew");
    await crew.selectOption("North & West");
    await expect(page.getByLabel("Selected day")).toHaveValue(tomorrow);
    await company.selectOption("summit");
    await page.goto(server.url + "/?tenant=summit#books/money-in");
    await page.getByTestId("tab-money-in-invoices").click();
    await page.getByRole("row", { name: /Hill Bikes/ }).click();
    const invoice = page.getByTestId("properties-inspector");
    await expect(invoice).toContainText("INV-204");
    await page.reload();
    await expect(invoice).toContainText("Hill Bikes");
    await page.getByRole("button", { name: "Close Properties Inspector" }).click();
    await expect(page).not.toHaveURL(/INV-204/);
    await page.getByRole("row", { name: /Hill Bikes/ }).click();
    await expect(invoice).toContainText("INV-204");
    await company.selectOption("harbor");
    await expect(crew).toHaveValue("North & West");
    await expect(page.getByLabel("Selected day")).toHaveValue(tomorrow);
    await expect(page.locator(".visit-shift")).toHaveCount(1);
    await expect(invoice).not.toBeVisible();
    await page.goBack();
    await expect(company).toHaveValue("summit");
    await expect(invoice).toContainText("INV-204");
    await page.goForward();
    await expect(company).toHaveValue("harbor");
    await expect(crew).toHaveValue("North & West");
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(server.url);
    await expect(crew).toHaveValue("North & West");
    await expect(page.locator(".visit-shift")).toContainText("Pearl Cafe");
    await page.screenshot({ path: info.outputPath("crew-phone.png") });
    await page.setViewportSize({ width: 1440, height: 900 });
    await company.selectOption("summit");
    await expect(invoice).toContainText("INV-204");
    await expect(invoice).toContainText("Hill Bikes");
    await page.screenshot({ path: info.outputPath("billing.png") });
    await page.goto(server.url + "/?tenant=harbor#work/jobs");
    await expect(job).toContainText("Bay Foods");
    await expect(invoice).not.toBeVisible();
  } finally {
    await server.stop();
  }
});
