import { expect, test } from "@playwright/test";
import { startLiveBomcadServer, attachLiveAuditor } from "./helpers/liveServer";
import { todayIsoDate } from "../src/lib/format";

test("two planters share one payment and a return restores just the second item", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const audit = attachLiveAuditor(page);
    const tenant = "birch-garden";
    const company = "US01";
    const base = "/tenants/" + tenant;
    const post = (path: string, body: object) => server.apiFetch(base + path, { method: "POST", body });
    await server.createTenant({ slug: tenant, company_code: company, business_profile: "smb_general", legal_name: "Birch Garden Center" });
    for (const [id, name, price] of [["POT-6", "Small blue planter", "26"], ["POT-10", "Large blue planter", "40"]]) {
      await post("/master/items", {
        id, name, company, sku: id, base_unit: "ea", kind: "purchased", standard_unit_cost_6dp: "11", default_sell_price: price,
      });
      await post("/ledger/movements", {
        movement_type: "561", company, plant: "US01-01", part_id: id, storage_location: "Bench 5", unit: "ea",
        qty: "1", expected_on_hand: "0", expected_reserved: "0", unit_cost: "11",
        posting_date: todayIsoDate(), reference: "OPENING", reason: "Counted today",
      });
    }
    const capture = async (name: string) => {
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBe(0);
      await page.screenshot({ path: info.outputPath(name + ".png") });
    };
    await server.authenticatePage(page, "#" + tenant + "/operations/inventory");
    await page.setViewportSize({ width: 390, height: 844 });
    await page.getByTestId("shelf-sell-POT-10").click();
    const form = page.getByRole("dialog", { name: "Counter sale" });
    await form.getByLabel("Sales tax (%)").fill("7.5");
    await form.getByLabel("Payment received").selectOption("card");
    await form.getByRole("button", { name: "Add another item" }).click();
    await form.getByLabel("Add another item").fill("blue 6");
    await form.getByRole("button", { name: /Small blue planter/ }).click();
    await expect(form).toContainText(/Sales tax \$4\.95\s*Total \$70\.95/);
    await capture("basket");
    const [sale] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("books.counter.sale")),
      form.getByRole("button", { name: "Record card payment" }).click(),
    ]);
    expect(sale.ok(), await sale.text()).toBeTruthy();
    const request = sale.request().postDataJSON();
    expect(request.lines.map((l: { part_id: string }) => l.part_id)).toEqual(["POT-10", "POT-6"]);
    const paid = page.getByRole("dialog", { name: "Paid receipt" });
    await expect(paid).toContainText(/Paid by card\s*\$70\.95/);
    await expect(paid).toContainText("Small blue planter");
    await capture("paid");
    for (const [label, file] of [["Receipt PDF", "sale"], ["Gift receipt PDF", "gift"]]) {
      const [pdf] = await Promise.all([page.waitForEvent("download"), paid.getByRole("button", { name: label, exact: true }).click()]);
      await pdf.saveAs(info.outputPath(file + ".pdf"));
    }
    await paid.getByRole("button", { name: "Open in Books" }).click();
    const record = page.getByTestId("properties-inspector");
    await expect(record).toContainText("Small blue planter");
    await page.reload();
    await expect(record).toContainText("Large blue planter");
    await capture("reopened");
    await record.getByRole("button", { name: "Return", exact: true }).click();
    const back = page.getByTestId("return-sale");
    await back.getByLabel("Item to return").selectOption({ index: 1 });
    await back.getByLabel("Name for the credit").fill("Hannah Bell");
    await expect(back).toContainText("Store credit$27.95");
    await capture("return");
    const [credit] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("books.invoices.credit")),
      back.getByRole("button", { name: "Issue credit" }).click(),
    ]);
    expect(credit.ok(), await credit.text()).toBeTruthy();
    expect(credit.request().postDataJSON()).toMatchObject({
      source_receipt_id: request.receipt_id, source_receipt_line: 2, amount: "26.00", tax_amount: "1.95",
      rma_restock: {part_id: "POT-6", quantity: "1"},
    });
    await expect(record).toContainText(/Credit available\s*\$27\.95/);
    await capture("credit");
    await page.getByRole("button", { name: "Close Properties Inspector" }).click();
    await page.getByRole("button", { name: "Counter totals" }).click();
    const till = page.getByTestId("counter-totals");
    await expect(till).toContainText(/Card payments\s*\$70\.95/);
    await expect(till).toContainText(/Store credit issued\s*\$27\.95/);
    await expect(till).toContainText(/Net sales before tax\s*\$40\.00/);
    await expect(till).toContainText(/Tax after returns\s*\$3\.00/);
    await capture("register");
    for (const [part, count] of [["POT-6", 1], ["POT-10", 0]] as const) {
      const { positions } = await server.apiFetch<{ positions: { on_hand: string }[] }>(
        base + "/ledger/stock?company=US01&part_id=" + part,
      );
      expect(positions.reduce((n, p) => n + Number(p.on_hand), 0)).toBe(count);
    }
    await audit.assertClean(page);
  } finally {
    await server.stop();
  }
});
