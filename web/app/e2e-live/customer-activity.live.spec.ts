import { expect, test } from "@playwright/test";
import { attachLiveAuditor, startLiveBomcadServer } from "./helpers/liveServer";

test("opens the original invoice from a later payment on the customer's account", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ ownerDisplayName: "Mateo" });
  try {
    const audit = attachLiveAuditor(page);
    const tenant = "mesa-maintenance";
    await server.createTenant({ slug: tenant, legal_name: "Mesa Maintenance", business_profile: "local_service" });
    const post = (op: string, body: object) =>
      server.apiFetch("/tenants/" + tenant + "/books/op/books." + op, { method: "POST", body });
    await post("service.customers.upsert", {
      customer_id: "ROSE", name: "Rose Bakery", payment_terms_days: 30, phone: "402-555-0116",
      properties: [{ property_id: "MAIN", label: "Main shop", street: "25 Orchard Street" }],
    });
    await post("invoices.create", {
      invoice_id: "INV-442", customer_id: "ROSE", customer_name: "Rose Bakery", date: "2026-10-30",
      lines: [{ description: "Replace the door closer", quantity: "1", unit_price: "88.00", is_service: true }],
      confirmed: true,
    });
    await post("payments.collect", {
      payment_id: "PAY-118", invoice_id: "INV-442", date: "2026-11-04",
      amount: "88.00", deposit_account: "1100", reference: "Check 221",
    });
    await server.authenticatePage(page, "#" + tenant + "/operations/sales/customers/ROSE");
    const activity = page.getByTestId("customer-360-audit-trail");
    await expect(activity).toContainText("Invoice INV-442 recorded");
    await expect(activity).toContainText("Oct 30, 2026");
    await expect(activity).toContainText("Nov 4, 2026");
    await expect(activity).not.toContainText("books.invoice_recorded");
    await activity.scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("history.png") });
    await page.setViewportSize({ width: 390, height: 844 });
    const payment = activity.getByRole("button", { name: "Payment received for invoice INV-442" });
    await activity.scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("history-phone.png") });
    await payment.click();
    await expect(page).toHaveURL(/books\/invoices.*INV-442/);
    await expect(page.getByText("Replace the door closer").first()).toBeVisible();
    await page.screenshot({ path: info.outputPath("invoice.png") });
    await audit.assertClean(page);
  } finally {
    await server.stop();
  }
});
