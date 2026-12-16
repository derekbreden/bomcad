import { expect, test } from "@playwright/test";
import { quoteText } from "./helpers/quoteText";
import { startLiveBomcadServer, attachLiveAuditor } from "./helpers/liveServer";

test("a cut of fabric keeps its yard price when a gift recipient swaps just one pack of buttons", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const audit = attachLiveAuditor(page);
    const tenant = "poppy-and-pin";
    await server.createTenant({ slug: tenant, company_code: "US01", business_profile: "smb_general", legal_name: "Poppy & Pin Fabrics" });
    await server.authenticatePage(page, "#" + tenant + "/operations/inventory");
    await page.setViewportSize({ width: 390, height: 844 });
    const capture = async (name: string) => {
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBe(0);
      await page.screenshot({ path: info.outputPath(name + ".png") });
    };
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    const form = page.getByTestId("inventory-count");
    for (const [part, name, unit, qty, cost, price] of [
      ["FAB", "Poppy cotton", "yd", "3.75", "6", "14"],
      ["IVY", "Ivory buttons", "pack", "4", "1.60", "3.25"],
      ["COR", "Coral buttons", "pack", "4", "1", "4"],
    ]) {
      if (part !== "FAB") await page.getByTestId("shelf-add-item").click();
      await form.getByLabel("Item name").fill(name);
      await form.getByLabel("Part number").fill(part);
      await form.getByLabel("Location", { exact: true }).fill("Cutting table");
      await form.getByLabel("Quantity counted").fill(qty);
      await form.getByRole("combobox", { name: "Unit", exact: true }).selectOption(unit);
      await form.getByLabel("Unit cost (USD/" + unit + ")").fill(cost);
      await form.getByLabel("Selling price (USD/" + unit + ")").fill(price);
      if (part === "FAB") await capture("count");
      await form.getByTestId("save-inventory-count").click();
      await expect(page.getByTestId("shelf-row-" + part)).toBeVisible();
    }
    await page.getByTestId("shelf-search-input").fill("poppy");
    await expect(page.getByTestId("shelf-row-FAB")).toContainText("$14.00/yd");
    await button("Actions for FAB").click();
    await page.getByRole("menuitem", { name: "Print price tags" }).click();
    const tags = page.getByRole("dialog", { name: "Price tags" });
    await expect(tags).toContainText("$14.00/yd");
    await tags.getByLabel("Number of tags").fill("0");
    await expect(button("Print tags")).toBeDisabled();
    await tags.getByLabel("Number of tags").fill("4");
    await capture("tags");
    await expect(button("Print 4 tags")).toBeEnabled();
    const sheet = info.outputPath("tags.pdf");
    await page.pdf({ path: sheet, format: "Letter" });
    const paper = await quoteText(sheet);
    expect(paper.split("$14.00/yd")).toHaveLength(5);
    expect(paper).toContain("Poppy & Pin Fabrics");
    expect(paper).toContain("Poppy cotton");
    expect(paper).not.toMatch(/\$6\.00|Cutting table|Unit cost|Number of tags|Inventory/);
    await button("Done").click();
    await page.getByTestId("shelf-row-FAB").getByText("Poppy cotton").click();
    const inspector = page.getByTestId("properties-inspector");
    await expect(inspector).toContainText("$14.00/yd");
    await inspector.getByRole("button", { name: "Print price tags" }).click();
    await expect(button("Print 1 tag")).toBeVisible();
    await button("Done").click();
    await button("Close Properties Inspector").click();
    await page.getByTestId("shelf-sell-FAB").click();
    const sale = page.getByRole("dialog", { name: "Counter sale" });
    await sale.getByLabel("Quantity (yd)").fill("1.5");
    await sale.getByLabel("Sales tax (%)").fill("8");
    await button("Save till rate").click();
    await button("Add another item").click();
    await sale.getByLabel("Add another item").fill("ivory");
    await sale.getByRole("button", { name: /Ivory buttons/ }).click();
    await sale.getByLabel("Quantity (pack)").fill("2");
    await sale.getByLabel("Payment method").selectOption("card");
    await expect(sale).toContainText("1.5 yd · 2 packs");
    await expect(sale).toContainText("Total $29.70");
    await capture("basket");
    await button("Record card payment").click();
    const paid = page.getByRole("dialog", { name: "Paid receipt" });
    await expect(paid).toContainText("1.5 yd × $14.00");
    await expect(paid).toContainText(/Paid by card\s*\$29\.70/);
    await capture("paid");
    for (const [label, file] of [["Receipt PDF", "sale"], ["Gift receipt PDF", "gift"]]) {
      const [pdf] = await Promise.all([page.waitForEvent("download"), button(label).click()]);
      await pdf.saveAs(info.outputPath(file + ".pdf"));
    }
    await button("Open in Books").click();
    const record = page.getByTestId("properties-inspector");
    await record.getByRole("button", { name: "Return", exact: true }).click();
    const back = page.getByTestId("return-sale");
    await expect(back).toContainText("1.5 yd sold");
    await capture("choose");
    await back.getByRole("button", { name: /Ivory buttons/ }).click();
    await back.getByLabel("Name for the credit").fill("June Lee");
    await capture("return");
    await button("Issue credit · $3.51").click();
    await record.getByRole("button", { name: "Choose a replacement" }).click();
    await page.getByLabel("Find a replacement").fill("coral");
    await page.getByRole("dialog").getByRole("button", { name: /Coral buttons/ }).click();
    await expect(sale).toContainText(/Balance due\s*\$0\.81/);
    await sale.getByLabel("Pay balance by").selectOption("cash");
    await sale.getByLabel("Cash received").fill("1");
    await capture("exchange");
    await button("Record $0.81 cash").click();
    await expect(paid).toContainText(/Change due\s*\$0\.19/);
    await capture("change");
    await button("Done").click();
    await page.reload();
    await page.getByTestId("shelf-search-input").fill("poppy");
    await expect(page.getByTestId("shelf-row-FAB")).toContainText("2.25 yd");
    await capture("shelf");
    for (const [part, count] of [["FAB", 2.25], ["IVY", 3], ["COR", 3]] as const) {
      const { positions } = await server.apiFetch<{ positions: { on_hand: string }[] }>(
        "/tenants/" + tenant + "/ledger/stock?company=US01&part_id=" + part,
      );
      expect(positions.reduce((n, p) => n + Number(p.on_hand), 0), part).toBe(count);
    }
    await button("Receipts & returns").click();
    await button("Counter totals").click();
    const day = page.getByTestId("counter-totals");
    await expect(day).toContainText(/Card payments\s*\$29\.70/);
    await expect(day).toContainText(/Cash received\s*\$0\.81/);
    await expect(day).toContainText(/Net sales before tax\s*\$28\.25/);
    await expect(day).toContainText(/Tax after returns\s*\$2\.26/);
    await capture("till");
    await audit.assertClean(page);
  } finally {
    await server.stop();
  }
});
