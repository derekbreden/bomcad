import { expect, test } from "@playwright/test";
import { todayIsoDate } from "../src/lib/format";
import { attachLiveAuditor, startLiveBomcadServer } from "./helpers/liveServer";

test("open a customer, visit, quote and calendar from the same company", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ webDir: process.env.BOMCAD_TEST_WEB, ownerDisplayName: "Ray Ellis" });
  try {
    const slug = "elm";
    const company = "US01";
    const today = todayIsoDate();
    await server.createTenant({ slug, legal_name: "Elm Electric", company_code: company, business_profile: "local_service" });
    const post = (path: string, body: unknown) => server.apiFetch("/tenants/" + slug + path, { method: "POST", body });
    for (const [id, name, phone] of [["FIRST", "Aster Cafe", "319-555-0116"], ["MORENO", "June Moreno", "319-555-0139"]]) {
      await post("/master/customers", {
        company, id, code: id, name, phone, email: id.toLowerCase() + "@example.test",
        sms_opt_in: false, payment_terms_days: 0, tax_exempt: false, properties: [],
      });
      await post("/books/op/books.service.visits.schedule", {
        source: "job", customer_id: id, location: "17 Sample Court", visit_date: today, price: "115.00",
        name: id === "MORENO" ? "Kitchen switch" : "Cafe sign", crew_id: "East", start_time: id === "MORENO" ? "08:00:00" : "11:00:00",
      });
    }
    await post("/sales/quotes", {
      company, id: "QT-101", customer_id: "MORENO", title: "Garage lights", quote_date: today,
      mode: "standard_lines", lines: [{ line_no: 1, description: "Wall sconces", qty: "1", unit: "ea", unit_price: "95.00", line_total: "95.00" }],
    });
    const auditor = attachLiveAuditor(page);
    await server.authenticatePage(page, "#elm/operations/quotes/QT-101");
    const quote = page.getByTestId("quote-review-QT-101");
    await expect(quote).toContainText("Garage lights");
    const palette = page.getByRole("dialog", { name: "Command Palette" });
    const search = async (text: string) => {
      await page.getByRole("button", { name: "Open Command Palette" }).click();
      await palette.getByRole("textbox").fill(text);
    };
    await search("June");
    const account = palette.getByRole("button", { name: /June Moreno \(MORENO\)/ });
    await expect(account).toContainText("319-555-0139");
    await expect(palette.getByRole("button", { name: /Garage lights/ })).toContainText("June Moreno");
    await expect(palette.getByRole("button", { name: /Kitchen switch/ })).toBeVisible();
    await expect(palette.getByText(/Cafe sign/)).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("customer-search.png") });
    await account.click();
    const detail = page.getByTestId("customer-360-detail");
    await expect(detail.getByRole("heading", { name: "June Moreno" })).toBeVisible();
    await expect(detail.getByRole("link", { name: "319-555-0139" })).toHaveAttribute("href", "tel:319-555-0139");
    await expect(detail.getByRole("button", { name: /Kitchen switch/ })).toBeVisible();
    await expect(detail.getByRole("button", { name: /Garage lights/ })).toBeVisible();
    await expect(detail.getByText(/Cafe sign/)).toHaveCount(0);
    await expect(page).toHaveURL(/#operations\/sales\/customers\/MORENO$/);
    await page.reload();
    await expect(detail.getByRole("heading", { name: "June Moreno" })).toBeVisible();
    const visit = detail.getByRole("button", { name: /Kitchen switch/ });
    await expect(visit).toBeVisible();
    await page.screenshot({ path: info.outputPath("account.png") });
    await search("0116");
    await palette.getByRole("button", { name: /Aster Cafe \(FIRST\)/ }).click();
    await expect(detail.getByRole("heading", { name: "Aster Cafe" })).toBeVisible();
    await expect(detail.getByRole("button", { name: /Cafe sign/ })).toBeVisible();
    await expect(visit).toHaveCount(0);
    await search("3195550139");
    await account.click();
    const desktop = page.viewportSize()!;
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(visit).toBeVisible();
    await expect(detail.getByRole("link", { name: "319-555-0139" })).toBeVisible();
    await page.screenshot({ path: info.outputPath("phone.png") });
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
    await visit.click();
    await page.setViewportSize(desktop);
    await expect(page.locator(".work-detail")).toContainText("Kitchen switch");
    await search("calendar");
    await palette.getByRole("button", { name: /Calendar.*visits/ }).click();
    await expect(page.getByLabel("Selected day")).toHaveValue(today);
    await page.screenshot({ path: info.outputPath("calendar.png") });
    await search("June sconces");
    await palette.getByRole("button", { name: /Garage lights/ }).click();
    await expect(quote).toBeVisible();
    await search("kitchen");
    await palette.getByRole("button", { name: /Kitchen switch/ }).click();
    await expect(page.locator(".work-detail")).toContainText("June Moreno");
    await page.screenshot({ path: info.outputPath("visit.png") });
    await auditor.assertClean(page);
  } finally {
    await server.stop();
  }
});
