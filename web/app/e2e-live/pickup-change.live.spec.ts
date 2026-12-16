import { expect, test } from "@playwright/test";
import { writeFile } from "node:fs/promises";
import { startLiveBomcadServer, attachLiveAuditor } from "./helpers/liveServer";
import { quoteText } from "./helpers/quoteText";
import { formatShortDate, todayIsoDate } from "../src/lib/format";
import type { SalesOrderDiagnosticsResponse } from "../src/types/domain";

test("move the last 1.75 yards to Saturday and carry the wrapping note to collection", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const audit = attachLiveAuditor(page, { allowHttpStatuses: [{ urlPattern: /SO-1842\/reschedule/, status: 409 }] });
    const tenant = "frames", company = "US01", plant = "US01-01", id = "SO-1842";
    const base = "/tenants/" + tenant, path = "/sales/orders/" + id;
    const today = todayIsoDate();
    const untilFriday = (12 - new Date(today + "T12:00:00").getDay()) % 7 || 7;
    const friday = todayIsoDate(untilFriday), saturday = todayIsoDate(untilFriday + 1);
    const note = "Use kraft paper. Ben can collect with Nell’s ticket.";
    const phone = "312-555-0144";
    const post = (slug: string, body: object) => server.apiFetch(base + slug, { method: "POST", body });
    await server.createTenant({ slug: tenant, company_code: company, business_profile: "smb_general", legal_name: "Grove Frame Room" });
    await post("/master/items", {
      id: "MAT-NV", company, sku: "MAT-NV", name: "Navy matting", base_unit: "yd",
      kind: "purchased", standard_unit_cost_6dp: "8", default_sell_price: "20",
    });
    await post("/ledger/movements", {
      movement_type: "561", company, plant, part_id: "MAT-NV", storage_location: "Workshop rolls",
      unit: "yd", qty: "1.75", expected_on_hand: "0", expected_reserved: "0", unit_cost: "8",
      posting_date: today, reference: "OPEN", reason: "Opening stock",
    });
    await post("/master/customers", {
      id: "NELL", company, code: "NELL", name: "Nell Gray", phone, payment_terms_days: 0,
      tax_exempt: false, sms_opt_in: false, properties: [],
    });
    await post(path + "/hold", {
      id, company, plant_id: plant, customer_id: "NELL", status: "confirmed", currency: "USD",
      order_date: today, requested_date: friday, payment_terms_days: 0,
      lines: [{ line_no: 1, item_id: "MAT-NV", description: "Navy matting", qty_ordered: "1.75",
        qty_shipped: "0", unit: "yd", unit_price: "20", requested_date: friday,
        configuration_json: { pickup_hold: { tax_rate: "8", staff_note: "Wrapped behind the cutter." } } }],
    });
    const capture = async (name: string) => {
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBe(0);
      await page.screenshot({ path: info.outputPath(name + ".png") });
    };
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    await server.authenticatePage(page, "#" + tenant + "/operations/orders");
    await page.setViewportSize({ width: 390, height: 844 });
    await button("View pickup").click();
    const panel = page.getByTestId("sales-order-detail-panel");
    await expect(button("Edit pickup")).toBeEnabled();
    await expect(panel).toContainText("Wrapped behind the cutter.");
    await capture("friday");
    await button("Edit pickup").click();
    await expect(page.getByLabel("Pickup date")).toHaveValue(friday);
    await page.getByLabel("Pickup date").fill(saturday);
    await page.getByLabel("Staff note").fill(note);
    await capture("edit");
    await button("Save pickup").click();
    await expect(panel).toContainText(note);
    await expect(panel).toContainText(formatShortDate(saturday, true));
    await expect(button("Edit pickup")).toBeEnabled();
    await capture("saturday");
    await button("Print pickup tag").click();
    const tag = await page.locator("iframe").last().evaluate(el => (el as HTMLIFrameElement).contentDocument?.documentElement.outerHTML);
    expect(tag).toContain("Sat, " + formatShortDate(saturday, true));
    expect(tag).toContain("1.75 yd");
    expect(tag).not.toMatch(/312-555|kraft|cutter|Gray|Ben/);
    await writeFile(info.outputPath("tag.html"), tag!);
    const pdf = info.outputPath("confirmation.pdf");
    const response = await page.request.get(server.apiBase + base + path + "/acknowledgement.pdf?company=" + company);
    expect(response.ok()).toBeTruthy();
    await writeFile(pdf, await response.body());
    const confirmation = await quoteText(pdf);
    expect(confirmation).toContain(saturday);
    expect(confirmation).not.toMatch(/kraft|cutter|Ben|312-555/);
    expect(confirmation).not.toContain(friday);
    await page.reload();
    await expect(page.getByTestId("so-mobile-card-" + id)).toContainText(formatShortDate(saturday, true));
    await button("Edit pickup").click();
    await page.getByLabel("Staff note").fill("Conflicting edit");
    const updated = "Blue ribbon. " + note;
    await page.route("**/SO-1842/reschedule", async route => {
      await post(path + "/reschedule", { company, expected_version: 2, requested_date: saturday, staff_note: updated });
      await route.continue();
    }, { times: 1 });
    await button("Save pickup").click();
    await expect(button("Review latest pickup")).toBeVisible();
    await capture("conflict");
    await button("Review latest pickup").click();
    await expect(panel).toContainText(updated);
    const diag = await server.apiFetch<SalesOrderDiagnosticsResponse>(base + path + "/diagnostics?company=" + company);
    expect(diag.order.lines[0].requested_date).toBe(saturday);
    expect(diag.pickup?.order_version).toBe(3);
    await page.getByTestId("sales-order-pickup").click();
    const payment = page.getByRole("dialog", { name: "Order pickup" });
    await expect(payment).toContainText("Payment date " + formatShortDate(today, true));
    await expect(payment).toContainText("Sat, " + formatShortDate(saturday, true));
    await expect(payment).toContainText(updated);
    await expect(payment.getByRole("link", { name: phone })).toHaveAttribute("href", "tel:" + phone);
    await expect(payment).toContainText("Total $37.80");
    await capture("collect");
    await page.setViewportSize({ width: 1280, height: 850 });
    await capture("desktop");
    const [paid] = await Promise.all([
      page.waitForRequest(r => r.url().endsWith("/pickup") && r.method() === "POST"),
      button("Complete pickup").click(),
    ]);
    expect(paid.postData()).not.toMatch(/kraft|cutter|312-555|staff_note/);
    const receipt = page.getByRole("dialog", { name: "Paid receipt" });
    await expect(receipt).toContainText("Total paid");
    await expect(receipt).not.toContainText(/kraft|cutter|312-555/);
    await capture("paid");
    const download = page.waitForEvent("download");
    await button("Receipt PDF").click();
    const file = info.outputPath("receipt.pdf");
    await (await download).saveAs(file);
    expect(await quoteText(file)).not.toMatch(/kraft|cutter|Ben|312-555/);
    await audit.assertClean(page);
  } finally {
    await server.stop();
  }
});
