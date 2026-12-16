import { expect, test } from "@playwright/test";
import { writeFile } from "node:fs/promises";
import { startLiveBomcadServer, attachLiveAuditor } from "./helpers/liveServer";
import { quoteText } from "./helpers/quoteText";
import { formatShortDate, todayIsoDate } from "../src/lib/format";

test("the pickup list and customer confirmation quote the same amount, then follow the paid receipt", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const audit = attachLiveAuditor(page);
    const tenant = "wool", company = "US01", date = todayIsoDate(), day = todayIsoDate(3);
    const base = "/tenants/" + tenant;
    const post = (path: string, body: Record<string, unknown>) => server.apiFetch(base + path, { method: "POST", body });
    const id = "SO-1248", path = "/sales/orders/" + id;
    await server.createTenant({ slug: tenant, company_code: company, business_profile: "smb_general", legal_name: "Loft & Loop Yarn" });
    await post("/master/items", {
      id: "IND-B", company, sku: "IND-B", name: "Indigo merino wool · dye lot B", base_unit: "ea",
      kind: "purchased", standard_unit_cost_6dp: "8", default_sell_price: "18",
    });
    await post("/ledger/movements", {
      movement_type: "561", company, plant: "US01-01", part_id: "IND-B", storage_location: "Blue cubby",
      unit: "ea", qty: "1", expected_on_hand: "0", expected_reserved: "0", unit_cost: "8",
      posting_date: date, reference: "OPEN", reason: "Opening stock",
    });
    await post("/master/customers", {
      id: "NELL", company, code: "NELL", name: "Nell Brooks", payment_terms_days: 0, tax_exempt: false,
      sms_opt_in: false, properties: [],
    });
    await post(path + "/hold", {
      id, company, plant_id: "US01-01", customer_id: "NELL", status: "confirmed", currency: "USD",
      order_date: date, requested_date: day, payment_terms_days: 0,
      lines: [{ line_no: 1, item_id: "IND-B", description: "Indigo merino wool · dye lot B", qty_ordered: "1",
        qty_shipped: "0", unit: "ea", unit_price: "18", requested_date: day,
        configuration_json: { pickup_hold: { tax_rate: "7.5", staff_note: "Yellow bag under the till." } } }],
    });
    const orders = "#" + tenant + "/operations/orders";
    await server.authenticatePage(page, orders);
    const confirmation = async (name: string) => {
      const file = info.outputPath(name + ".pdf");
      const response = await page.request.get(server.apiBase + base + path + "/acknowledgement.pdf?company=" + company);
      expect(response.ok()).toBeTruthy();
      await writeFile(file, await response.body());
      const text = await quoteText(file);
      expect(text).not.toMatch(/ship|yellow bag/i);
      return text;
    };
    const row = page.getByTestId("so-row-" + id);
    await expect(row).toContainText("$19.35");
    await expect(row).toContainText("Nell Brooks");
    await expect(row).toContainText("Ready for pickup");
    await expect(page.getByTestId("sales-orders-table")).not.toContainText(/Ship|18\.00|Plant/);
    await page.screenshot({ path: info.outputPath("orders.png") });
    expect(await confirmation("held")).toMatch(/Due at pickup.*19\.35/);
    await page.setViewportSize({ width: 390, height: 844 });
    const card = page.getByTestId("so-mobile-card-" + id);
    await expect(card).toContainText("Pickup " + formatShortDate(day, true));
    await expect(card).toContainText("$19.35");
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await page.screenshot({ path: info.outputPath("phone.png") });
    await card.getByRole("button", { name: "View pickup" }).click();
    const panel = page.getByTestId("sales-order-detail-panel");
    await expect(panel).toContainText(/Due at pickup\s*\$19\.35/);
    const collect = panel.getByTestId("sales-order-pickup");
    await expect(collect).toBeEnabled();
    await page.screenshot({ path: info.outputPath("hold.png") });
    await collect.click();
    const payment = page.getByRole("dialog", { name: "Order pickup" });
    await payment.getByLabel("Sales tax (%)").fill("8");
    await payment.getByRole("button", { name: "Complete pickup" }).click();
    const paid = page.getByRole("dialog", { name: "Paid receipt" });
    await expect(paid).toContainText("$19.44");
    await paid.getByRole("button", { name: "Done" }).click();
    await expect(page.getByTestId("shelf-row-IND-B")).toBeVisible();
    await page.goto(server.url + "/?tenant=" + tenant + "#operations/orders");
    await expect(card).toContainText("Picked up");
    await page.reload();
    await expect(card).toContainText("Picked up");
    await expect(card).toContainText("$19.44");
    const acknowledgement = await confirmation("collected");
    expect(acknowledgement).toMatch(/Receipt total.*19\.44/);
    expect(acknowledgement).not.toMatch(/Pickup date|Due at pickup/i);
    expect(acknowledgement).toContain(day);
    expect(acknowledgement).toContain(date);
    await card.click();
    await expect(panel).toContainText("Scheduled pickup " + formatShortDate(day, true));
    await expect(panel).toContainText("Picked up · " + formatShortDate(date, true));
    await expect(panel).toContainText(/Delivered margin\s*\$10\.00/);
    await expect(panel).not.toContainText(/Due at pickup|Collect payment|Goods shipped/);
    await expect(panel).toContainText(/Receipt total\s*\$19.44/);
    await page.screenshot({ path: info.outputPath("collected.png") });
    await panel.getByRole("button", { name: /View receipt/ }).click();
    const inspector = page.getByTestId("properties-inspector");
    await expect(inspector).toContainText(id);
    await expect(inspector).toContainText("$19.44");
    await expect(inspector).toContainText(/Balance due\s*\$0\.00/);
    await page.screenshot({ path: info.outputPath("books.png") });
    await page.setViewportSize({ width: 1280, height: 860 });
    await page.goto(server.url + "/?tenant=" + tenant + "#operations/orders");
    await page.getByTestId("sales-tab-customers").click();
    await page.getByTestId("customer-row-NELL").click();
    const collected = page.getByTestId("customer-360-detail").getByRole("button", { name: /SO-1248/ });
    await expect(collected).toContainText("Picked up");
    await expect(page.getByTestId("customer-360-credit-card")).toHaveCount(0);
    await page.setViewportSize({ width: 390, height: 844 });
    await page.screenshot({ path: info.outputPath("pickup-customer.png") });
    await page.setViewportSize({ width: 1280, height: 860 });
    await expect(collected).toContainText("$19.44");
    await expect(collected).toContainText(formatShortDate(date, true));
    await page.screenshot({ path: info.outputPath("customer.png") });
    await collected.click();
    await expect(panel).toContainText(/Receipt total\s*\$19\.44/);
    await audit.assertClean(page);
  } finally {
    await server.stop();
  }
});

test("a clerk can release the last vase or collect the agreed amount after reopening", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const audit = attachLiveAuditor(page);
    const tenant = "stoneware", company = "US01", date = todayIsoDate(), pickupDay = todayIsoDate(4);
    const base = "/tenants/" + tenant;
    const post = (path: string, body: Record<string, unknown>) => server.apiFetch(base + path, { method: "POST", body });
    await server.createTenant({ slug: tenant, company_code: company, business_profile: "smb_general", legal_name: "Little Pond Pottery" });
    await post("/master/items", {
      id: "VASE", company, sku: "VASE", name: "Blue stoneware vase", base_unit: "ea",
      kind: "purchased", standard_unit_cost_6dp: "46", default_sell_price: "108",
    });
    await post("/ledger/movements", {
      movement_type: "561", company, plant: "US01-01", part_id: "VASE", storage_location: "Front window",
      unit: "ea", qty: "1", expected_on_hand: "0", expected_reserved: "0", unit_cost: "46",
      posting_date: date, reference: "OPEN", reason: "Opening stock",
    });
    await post("/master/customers", {
      id: "ART", company, code: "ART", name: "Art Center", payment_terms_days: 0, tax_exempt: true,
      exemption_cert_no: "ART-41", sms_opt_in: false, properties: [],
    });
    await server.authenticatePage(page, "#" + tenant + "/operations/inventory");
    await page.setViewportSize({ width: 390, height: 844 });
    const capture = async (name: string) => {
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
      await page.screenshot({ path: info.outputPath(name + ".png") });
    };
    const form = page.getByRole("dialog", { name: "Hold for pickup" });
    const shelf = page.getByTestId("shelf-row-VASE");
    const panel = page.getByTestId("sales-order-detail-panel");
    const hold = async (who: string) => {
      await form.getByLabel("Pickup date").fill(pickupDay);
      const [response] = await Promise.all([
        page.waitForResponse(r => r.url().endsWith("/hold") && r.request().method() === "POST"),
        form.getByRole("button", { name: "Set aside" }).click(),
      ]);
      expect(response.ok(), await response.text()).toBeTruthy();
      const id = response.request().postDataJSON().id;
      await expect(shelf).toContainText("1 for " + who);
      const summary = await server.apiFetch<{ by_order: Record<string, { error_count: number; warning_count: number }> }>(
        base + "/sales/orders/readiness-summary?company=" + company,
      );
      expect(summary.by_order[id]).toMatchObject({ error_count: 0, warning_count: 0 });
      await page.reload();
      await expect(shelf).toContainText("1 for " + who);
      await page.getByRole("button", { name: "Actions for VASE" }).click();
      await expect(page.getByRole("menuitem", { name: "Sell", exact: true })).toHaveCount(0);
      await page.keyboard.press("Escape");
      await page.getByTestId("shelf-orders-VASE").click();
      await expect(panel).toContainText(id);
      await expect(panel).toContainText("Ready for pickup");
      await expect(panel).not.toContainText(/blocked|ship.to|ship order|address is missing/i);
      return id;
    };

    await page.getByTestId("shelf-hold-VASE").click();
    await form.getByLabel("Hold for").fill("Art");
    await form.getByRole("button", { name: /Art Center/ }).click();
    await expect(form).toContainText("Tax exempt");
    await hold("Art Center");
    await panel.getByRole("button", { name: "Collect payment at pickup" }).click();
    const payment = page.getByRole("dialog", { name: "Order pickup" });
    await expect(payment).toContainText(/Total\s*\$108\.00/);
    await expect(payment.getByLabel("Sales tax (%)")).toHaveCount(0);
    await capture("tax-exempt");
    await payment.getByRole("button", { name: "Back to order" }).click();
    await panel.getByRole("button", { name: "Release hold" }).click();
    await page.getByTestId("so-cancel-confirm-btn").click();
    await expect(page.getByTestId("shelf-sell-VASE")).toBeVisible();
    await expect(shelf).not.toContainText("Art Center");
    await capture("back-on-shelf");

    await page.getByTestId("shelf-sell-VASE").click();
    await page.getByLabel("Sales tax (%)").fill("7.5");
    await page.getByRole("button", { name: "Hold for pickup" }).click();
    await form.getByLabel("Hold for").fill("Keisha Ray");
    await form.getByRole("button", { name: "New customer" }).click();
    await page.getByLabel("Phone", { exact: true }).fill("319-555-0104");
    await page.getByRole("button", { name: "Save customer" }).click();
    await expect(form).toContainText(/Due at pickup\s*\$116\.10/);
    await form.getByLabel("Staff note").fill("Bring the padded crate & dolly.");
    const order = await hold("Keisha Ray");
    await expect(panel).toContainText("Bring the padded crate & dolly.");
    await panel.getByRole("button", { name: "Print pickup tag" }).click();
    const tag = await page.locator("iframe").last().evaluate(el => (el as HTMLIFrameElement).contentDocument?.body.innerText);
    expect(tag).toContain("Keisha R.");
    expect(tag).toContain(order);
    expect(tag).toContain("Blue stoneware vase");
    expect(tag).not.toMatch(/319-555|\$|Ray|dolly|108\.00|116\.10/);
    await expect(panel.getByRole("link", { name: "319-555-0104" })).toHaveAttribute("href", "tel:319-555-0104");
    await capture("ready-for-pickup");
    await panel.getByRole("button", { name: "Collect payment at pickup" }).click();
    await expect(payment.getByLabel("Sales tax (%)")).toHaveValue("7.5");
    await payment.getByLabel("Cash received").fill("120");
    await expect(payment).toContainText(/Change due\s*\$3\.90/);
    await payment.getByRole("button", { name: "Complete pickup" }).click();
    const receipt = page.getByRole("dialog", { name: "Paid receipt" });
    await expect(receipt).toContainText(order);
    await expect(receipt).toContainText(/Total paid\s*\$116\.10/);
    await capture("paid");
    await expect(panel).toHaveCount(0);
    await expect(receipt).not.toContainText("dolly");
    await receipt.getByRole("button", { name: "Done" }).click();
    await expect(shelf).toBeVisible();
    await expect(page.getByText("Delivered margin", { exact: true })).toHaveCount(0);
    await capture("after-collection");
    await audit.assertClean(page);
  } finally {
    await server.stop();
  }
});
