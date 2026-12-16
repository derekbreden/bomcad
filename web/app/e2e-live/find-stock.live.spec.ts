import { expect, test } from "@playwright/test";
import { attachLiveAuditor, startLiveBomcadServer } from "./helpers/liveServer";
import { todayIsoDate } from "../src/lib/format";

test("a clerk finds the exact shelf across sizes, similar numbers and companies", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ ownerDisplayName: "Jo Kelley" });
  try {
    const auditor = attachLiveAuditor(page);
    const company = "US01";
    for (const [slug, legal_name] of [["spoke", "Three Speed Bikes"], ["canyon", "Canyon Cycle Works"]]) {
      await server.createTenant({ slug, legal_name, company_code: company, business_profile: "smb_general" });
    }
    async function item(tenant: string, id: string, sku: string, name: string, shelf?: string, count = "1") {
      const post = (path: string, body: object) =>
        server.apiFetch("/tenants/" + tenant + path, { method: "POST", body: { company, ...body } });
      await post("/master/items", {
        id, sku, name, kind: "purchased", base_unit: "ea", standard_unit_cost_6dp: "4.25", default_sell_price: "11.50",
      });
      if (shelf) await post("/ledger/movements", {
        movement_type: "561", plant: "US01-01", storage_location: shelf, part_id: id, qty: count, unit: "ea",
        expected_on_hand: "0", expected_reserved: "0", unit_cost: "4.25", posting_date: todayIsoDate(),
        reference: "OPENING", reason: "On the shelf",
      });
    }
    await item("spoke", "B-8", "TU-590-S", "26 x 1 3/8 tube · Schrader (37-590)", "Tires · Drawer 3");
    await item("spoke", "B-80", "TU-590-S0", "26 × 1 3/8 tube · Presta (37-590)", "Tires · Drawer 2", "3");
    for (let i = 0; i < 51; i++) await item("spoke", "A-" + i, "KIT-" + i, "Patch kit " + i);
    await item("canyon", "B-8", "TU-590-S", "Hydraulic fork seal kit", "Canyon · Bin 1", "9");
    await server.authenticatePage(page, "#spoke/books/invoices");
    const palette = page.getByRole("dialog", { name: "Command Palette" });
    const input = palette.getByRole("textbox");
    const search = async (term: string) => {
      await page.getByRole("button", { name: "Open Command Palette" }).click();
      await expect(input).toBeFocused();
      await input.fill(term);
    };
    const row = page.getByTestId("shelf-row-B-8");
    const shelf = page.getByLabel("Find a part or location");
    const exact = palette.getByRole("button", { name: /Schrader.*1 ea available.*Drawer 3.*TU-590-S/ });
    await page.setViewportSize({ width: 390, height: 844 });
    await search("26 tube");
    await expect(exact).toBeVisible();
    await expect(palette.getByRole("button", { name: /Presta.*3 ea available/ })).toBeVisible();
    await expect(palette.getByText("Searching…")).not.toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await page.screenshot({ path: info.outputPath("sizes-phone.png") });
    await exact.click();
    await expect(shelf).toHaveValue("TU-590-S");
    await expect(row).toContainText("Tires · Drawer 3");
    await expect(row).toContainText("$11.50");
    await expect(page.getByTestId("shelf-row-B-80")).toHaveCount(0);
    await expect(row.getByRole("button", { name: "Count" })).toBeVisible();
    await page.screenshot({ path: info.outputPath("drawer-phone.png") });
    await row.getByRole("button", { name: "Sell", exact: true }).click();
    const till = page.getByRole("dialog", { name: "Counter sale" });
    await expect(till).toContainText("Schrader");
    await expect(till.getByLabel("Unit price (USD)")).toHaveValue("11.50");
    await page.keyboard.press("Escape");
    await page.setViewportSize({ width: 1366, height: 860 });
    await shelf.fill("26×1⅜  drawer3");
    await expect(row).toBeVisible();
    await page.getByRole("button", { name: /Low or out/ }).click();
    await expect(row).toHaveCount(0);
    await search("tu-590-s");
    await input.press("Enter");
    await expect(row).toHaveClass(/selected/);
    await expect(page.getByTestId("shelf-row-B-80")).toHaveCount(0);
    await search("catalog tu-590-s");
    await palette.getByRole("button", { name: /Schrader.*catalog/i }).click();
    await expect(page.getByText("Material Master · B-8", { exact: true })).toBeVisible();
    await page.keyboard.press("Escape");
    await page.getByRole("combobox", { name: "Company scope selector" }).selectOption("canyon");
    await search("26 tube");
    await expect(palette).toContainText("No matching views or records.");
    await input.fill("tu-590-s");
    await palette.getByRole("button", { name: /Hydraulic fork seal kit.*9 ea available/ }).click();
    await expect(row).toContainText("Canyon · Bin 1");
    await expect(row).toContainText("9 ea");
    await auditor.assertClean(page);
  } finally {
    await server.stop();
  }
});
