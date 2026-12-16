import { expect, test } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";
import { dayPlus } from "../src/areas/books/cashPlan";
import { todayIsoDate } from "../src/lib/format";

test("the lift fits the fleet budget but the balance depends on an expected payment", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ ownerDisplayName: "Fleet owner" });
  try {
    await server.apiFetch("/tenants/seed-sample", {
      method: "POST", body: { sample: "local_service", slug: "fleet", utc_offset_minutes: -new Date().getTimezoneOffset() },
    });
    const records = () => server.apiFetch("/tenants/fleet/books/op/books.journal.list", {
      method: "POST", body: { company: "SE01", account: "1100", as_of: todayIsoDate() },
    });
    const before = await records();
    await server.authenticatePage(page, "#tenants/fleet/work/issues/CAP-1?project=CAP");
    await expect(page.locator(".purchase-figures")).toContainText("$200.00 would remain");
    await page.locator(".purchase-timing summary").click();
    await page.getByLabel("Bank account", { exact: true }).selectOption("1100");
    await page.getByLabel("Keep in bank").fill("22000");
    const result = page.locator(".timing-result");
    await expect(result).toContainText("$400.00 short");
    await expect(result).toContainText("Oakridge Dental Plaza");
    await page.screenshot({ path: info.outputPath("fleet-short.png") });
    const first = page.getByRole("button", { name: /first date/ });
    await first.click();
    await expect(page.getByLabel("Pay on", { exact: true })).toHaveValue(dayPlus(todayIsoDate(), 12));
    await expect(result).toContainText("$280.00 above");
    await page.setViewportSize({ width: 390, height: 844 });
    await page.getByLabel("Deposit today").fill("4200");
    await page.getByLabel("Customers pay two weeks later").check();
    await expect(result).toContainText("$400.00 short");
    await expect(result).toContainText("$600.00");
    await page.screenshot({ path: info.outputPath("fleet-delay.png") });
    await first.click();
    await expect(page.getByLabel("Balance due", { exact: true })).toHaveValue(dayPlus(todayIsoDate(), 26));
    await expect(result).toContainText("$280.00 above");
    await page.screenshot({ path: info.outputPath("fleet-balance.png") });
    await page.getByLabel("Deposit today").fill("4500");
    await expect(result).toContainText("Deposit breaks");
    await expect(first).toHaveCount(0);
    await page.reload();
    await expect(page.locator(".purchase-figures")).toContainText("$200.00 would remain");
    expect(await records()).toEqual(before);
  } finally {
    await server.stop();
  }
});

test("a slow customer and two paydays change the plan without changing the checkbook", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ ownerDisplayName: "Shop owner" });
  try {
    await server.createTenant({
      slug: "river", company_code: "RIV", legal_name: "River Bend Service", business_profile: "local_service",
    });
    const op = (name: string, args: Record<string, unknown>) =>
      server.apiFetch(`/tenants/river/books/op/books.${name}`, {
        method: "POST", body: { company: "RIV", ...args },
      });
    await op("journal.post", {
      entry_id: "START", date: "2026-12-01", memo: "Owner contribution", reference: "First deposit",
      lines: [{ account: "1100", debit: "8000" }, { account: "3100", credit: "8000" }],
    });
    await op("bills.record", {
      bill_id: "SP-102", date: "2026-12-10", vendor_id: "SUP", vendor_name: "Hillside Supply",
      offset_account: "5010", due_date: "2026-12-23", amount: "6450", description: "Parts",
    });
    await op("invoices.create", {
      invoice_id: "I-501", date: "2026-12-01", customer_id: "NORTH", customer_name: "North Mill",
      due_date: "2026-12-21", lines: [{ description: "Install", quantity: "1", unit_price: "6000", is_service: true }],
    });
    const records = () => Promise.all(["journal.list", "invoices.list", "bills.list"].map(name =>
      op(name, { account: "1100", as_of: "2026-12-15" })));
    const before = await records();
    await page.clock.setFixedTime(new Date(2026, 11, 15, 12));
    await server.authenticatePage(page, "#tenants/river/books/banking");
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    await page.getByRole("tab", { name: "Cash plan" }).click();
    const summary = page.locator(".cash-summary");
    await expect(summary).toContainText("$8,000.00");
    await button("Add payment").click();
    const form = page.locator("#cash-edit");
    await form.getByLabel("Name").fill("Payroll");
    await form.getByLabel("Amount").fill("2400");
    await form.getByLabel("First date").fill("2026-12-18");
    await form.getByLabel("Repeat").selectOption("14");
    await form.getByLabel("Through").fill("2027-01-01");
    await button("Update plan").click();
    await expect(summary).toContainText("$2,750.00");
    await page.screenshot({ path: info.outputPath("payroll.png") });
    await button("North Mill · Plan date").click();
    await button("Two weeks late").click();
    await expect(summary).toContainText("Dec 23");
    await expect(summary).toContainText("-$850.00");
    await expect(summary).toContainText("$3,250.00");
    await page.screenshot({ path: info.outputPath("short.png") });
    await page.setViewportSize({ width: 390, height: 844 });
    await page.reload();
    await expect(summary).toContainText("-$850.00");
    await expect(page.locator(".cash-row").filter({ hasText: "Payroll" })).toHaveCount(2);
    await page.screenshot({ path: info.outputPath("reopen.png") });
    await button("Hillside Supply · Plan date").click();
    await form.getByLabel("Expected date").fill("2027-01-07");
    await button("Update plan").click();
    await expect(summary).toContainText("$2,750.00");
    await expect(summary).not.toContainText("First shortfall");
    await expect(page.locator(".cash-row").filter({ hasText: "Hillside" })).toContainText("Due Dec 23");
    await page.screenshot({ path: info.outputPath("arrange.png") });
    await button("By week").click();
    await expect(page.locator(".cash-plan tbody tr")).toHaveCount(13);
    await button("Reset plan").click();
    await button("Clear assumptions").click();
    await expect(summary).toContainText("$7,550.00");
    expect(await records()).toEqual(before);
  } finally {
    await server.stop();
  }
});
