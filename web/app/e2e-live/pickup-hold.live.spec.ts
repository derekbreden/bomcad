import { expect, test } from "@playwright/test";
import { startLiveBomcadServer, attachLiveAuditor } from "./helpers/liveServer";
import { todayIsoDate } from "../src/lib/format";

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
