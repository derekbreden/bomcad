import { expect, test } from "@playwright/test";
import { startLiveBomcadServer, attachLiveAuditor } from "./helpers/liveServer";
import { todayIsoDate } from "../src/lib/format";

test("a stockroom can supply a crew and order replacements without a BOM", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const auditor = attachLiveAuditor(page);
    const tenant = "hill-park", company = "US01", plant = "US01-01";
    const part = "PACK", today = todayIsoDate();
    await server.createTenant({ slug: tenant, company_code: company, business_profile: "smb_general", legal_name: "Hill Park" });
    const post = (path: string, body: Record<string, unknown>) =>
      server.apiFetch(`/tenants/${tenant}${path}`, { method: "POST", body });
    await post("/master/items", {
      id: part, company, sku: part, name: "Filter packs", base_unit: "ea", kind: "purchased",
      standard_unit_cost_6dp: "8.25", default_sell_price: "12.00",
    });
    await post("/ledger/movements", {
      movement_type: "701", company, plant, part_id: part, storage_location: "A-4",
      unit: "ea", qty: "17", expected_on_hand: "0", expected_reserved: "0", unit_cost: "8.25",
      posting_date: today, reference: "COUNT", reason: "On the shelf",
    });
    await post("/master/vendors", {
      id: "V1", code: "V1", name: "Filter Supply", company, currency: "USD",
      payment_terms_days: 15, track_1099: false, form_1099_type: "none", is_subcontractor: false,
    });
    await post("/procure/purchase-orders", {
      id: "PO-100", company, plant_id: plant, vendor_id: "V1", order_date: today, currency: "USD", status: "issued",
      lines: [{ line_no: 1, item_id: part, description: "Filter packs", qty_ordered: "12", unit: "ea", unit_cost: "8.25" }],
    });
    await post("/procure/purchase-orders/PO-100/receive", {
      company, posting_date: today, storage_location: "A-4", lines: [{ po_line_no: 1, quantity_received: "4" }],
    });
    await server.authenticatePage(page, `#${tenant}/operations/inventory`);
    const main = page.getByRole("main");
    await expect(main.getByText("Filter packs", { exact: true }).first()).toBeVisible();
    await main.getByText("Stock Movements", { exact: true }).first().click();
    await page.getByTestId("post-stock-movement-btn").click();
    await page.selectOption("#mvt-type", "261");
    await page.fill("#mvt-part", part);
    await expect(page.locator("#mvt-sloc")).toHaveValue("A-4");
    await expect(page.locator("#mvt-order")).toHaveAttribute("required", "");
    await page.selectOption("#mvt-type", "201");
    await page.fill("#mvt-qty", "10");
    await page.fill("#mvt-ref", "Maintenance crew");
    await page.getByTestId("submit-stock-movement-btn").click();
    const row = main.getByRole("row").filter({ hasText: "Maintenance crew" });
    await expect(row).toContainText("-10 ea");
    await expect(row).toContainText("A-4");
    await page.screenshot({ path: info.outputPath("issued.png") });
    await page.getByTestId("studio-switcher").click();
    await page.getByTestId("studio-bom").click();
    await page.getByTestId("sidebar-ops.purchasing").click();
    await expect(page.getByTestId("purchasing-summary")).toContainText("$66.00");
    const po = main.getByRole("row").filter({ hasText: "PO-100" });
    await expect(po).toContainText("$99.00");
    await expect(po).toContainText("4 received · 8 still due");
    await expect(po).toContainText("$66.00 on order");
    await page.screenshot({ path: info.outputPath("purchase.png") });
    await po.getByRole("button", { name: /actions|more/i }).click();
    await page.getByText("Download PDF", { exact: true }).first().click();
    await page.getByLabel("Street address").fill("42 Orchard Lane");
    await page.getByLabel("City", { exact: true }).fill("Orchard");
    await page.getByLabel("State or province").fill("IA");
    await page.getByLabel("Postal code").fill("50460");
    const download = page.waitForEvent("download");
    await page.getByRole("button", { name: "Save address and download PDF" }).click();
    await (await download).saveAs(info.outputPath("supplier.pdf"));
    await auditor.assertClean(page);
  } finally {
    await server.stop();
  }
});
