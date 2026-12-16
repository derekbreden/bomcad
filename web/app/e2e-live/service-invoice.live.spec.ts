import { expect, test } from "@playwright/test";
import { todayIsoDate } from "../src/lib/format";
import { startLiveBomcadServer } from "./helpers/liveServer";

test("two equal visits on one service code open their own invoices when billed in reverse order", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const tenant = "spring-electric", company = "US01", order = "SO-LIGHTING", customer = "NORTHSTAR";
    const today = todayIsoDate();
    const post = <T>(path: string, data: Record<string, unknown>) =>
      server.apiFetch<T>(`/tenants/${tenant}/${path}`, { method: "POST", body: { company, ...data } });
    const visits = [
      { line_no: 10, description: "Kitchen lighting", start_time: "09:30:00" },
      { line_no: 20, description: "Garage lighting", start_time: "07:00:00" },
    ];
    await server.createTenant({ slug: tenant, company_code: company, business_profile: "enterprise_mfg", legal_name: "Spring Electric" });
    await post("master/customers", { id: customer, code: customer, name: "Northstar" });
    await post("master/items", {
      id: "INSTALL-HR", sku: "INSTALL-HR", name: "Electrical installation", kind: "service",
      base_unit: "hr", default_sell_price: "95", standard_unit_cost_6dp: "42",
    });
    await post("master/sales-orders", {
      id: order, customer_id: customer, status: "confirmed", plant_id: "US01-01", currency: "USD", order_date: today,
      lines: visits.map(({ line_no, description }) => ({
        line_no, description, item_id: "INSTALL-HR", qty_ordered: "2", qty_shipped: "0", unit: "hr", unit_price: "95",
      })),
    });
    const booked = [];
    for (const { line_no, description, start_time } of visits) {
      const { visit_id } = await post<{ visit_id: string }>("books/op/books.service.visits.schedule", {
        source: "job", customer_id: customer, name: description, price: "190", location: "Northstar offices",
        sales_line: { order_id: order, line_no, unit: "hr" }, visit_date: today, crew_id: "West crew", start_time,
      });
      booked.push({ visit_id, line_no, description });
    }

    const button = (name: string) => page.getByRole("button", { name, exact: true });
    const bill = page.getByTestId("create-invoice-drawer");
    const path = `sales/orders/${order}`;
    const job = (visit: string) => `${server.url}/?tenant=${tenant}#work/jobs/${visit}`;
    await server.authenticatePage(page, `#${tenant}/books/overview`);
    for (const [index, { visit_id, line_no, description }] of booked.reverse().entries()) {
      await post("books/op/books.service.visits.complete", { visit_id });
      await post(path + "/ship", { posting_date: today, lines: [{ line_no, quantity_shipped: "2" }] });
      await page.goto(job(visit_id));
      await expect(page.getByText("2 hr delivered without a linked invoice")).toBeVisible();
      await expect(button("Open invoice")).toHaveCount(0);
      await button("Open order").click();
      await button("Invoice delivery").click();
      await expect(bill).toContainText(`Job ${visit_id} · Order line ${line_no}`);
      await expect(bill).toContainText(description);
      await page.screenshot({ path: info.outputPath("bill-" + visit_id + ".png") });
      const [response] = await Promise.all([
        page.waitForResponse(r => r.url().endsWith(path + "/invoice")),
        page.getByTestId("submit-create-invoice-btn").click(),
      ]);
      expect(response.ok(), await response.text()).toBeTruthy();
      const payload = response.request().postDataJSON();
      expect(payload.lines).toEqual([expect.objectContaining({ line_no, is_service: true, part_id: "INSTALL-HR" })]);
      await post(path + "/invoice", payload);
      await expect(bill).toBeHidden();
      await expect(button(`INV-${order}-${index + 1}`)).toBeVisible();
    }

    await post("books/op/books.payments.collect", {
      payment_id: "PAY-GARAGE", invoice_id: `INV-${order}-1`, date: today,
      amount: "80.00", deposit_account: "1100", reference: "Garage payment",
    });
    for (const [index, { visit_id }] of booked.entries()) {
      await page.goto(job(visit_id));
      await expect(button("Open invoice")).toHaveCount(1);
      await expect(page.getByText(index ? "Invoice total $190.00 · Open" : "$110.00 open")).toBeVisible();
      await expect(page.getByText(/Payment \$80\.00/)).toHaveCount(index ? 0 : 1);
      await page.screenshot({ path: info.outputPath("visit-" + visit_id + ".png") });
      await button("Open invoice").click();
      await expect(page).toHaveURL(new RegExp(`#books/invoices/INV-${order}-${index + 1}$`));
    }
  } finally {
    await server.stop();
  }
});
