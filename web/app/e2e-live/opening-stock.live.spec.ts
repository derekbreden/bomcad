import { expect, test } from "@playwright/test";
import { attachLiveAuditor, startLiveBomcadServer } from "./helpers/liveServer";
import { todayIsoDate } from "../src/lib/format";

test("owned stock stays out of income through the first cash and card sales and a return", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const auditor = attachLiveAuditor(page);
    const tenant = "three-speed", company = "US01", date = todayIsoDate();
    const base = "/tenants/" + tenant;
    await server.createTenant({ slug: tenant, company_code: company, business_profile: "smb_general", legal_name: "Three Speed Bikes" });
    const post = (path: string, body: Record<string, unknown>) => server.apiFetch(base + path, { method: "POST", body });
    const checkIncome = async (accrual: number, cash = accrual) => {
      for (const basis of ["accrual", "cash"]) {
        const result = await server.apiFetch<{ income_statement: { net_income: string } }>(
          base + "/finance/statements?company=" + company + "&basis=" + basis + "&from=" + date + "&to=" + date,
        );
        expect(Number(result.income_statement.net_income) + 0, basis).toBe(basis === "cash" ? cash : accrual);
      }
    };
    await server.authenticatePage(page, "#" + tenant + "/operations/inventory");
    const opening = page.getByTestId("inventory-count");
    async function count(name: string, part: string, qty: string, cost: string, price: string) {
      await opening.getByLabel("Item name").fill(name);
      await opening.getByLabel("Part number").fill(part);
      await opening.getByLabel("Location", { exact: true }).fill("Wall");
      await opening.getByLabel("Quantity counted").fill(qty);
      await opening.getByLabel("Unit cost (USD)").fill(cost);
      await opening.getByLabel("Selling price (USD)").fill(price);
      await page.screenshot({ path: info.outputPath(part + "-opening.png") });
      const [posted] = await Promise.all([
        page.waitForResponse(r => r.url().endsWith("ledger/movements") && r.request().method() === "POST"),
        opening.getByTestId("save-inventory-count").click(),
      ]);
      expect(posted.ok(), await posted.text()).toBeTruthy();
      const movement = posted.request().postDataJSON();
      expect(movement.movement_type).toBe("561");
      await expect(page.getByTestId("shelf-row-" + part)).toBeVisible();
      return movement.plant;
    }
    const plant = await count("Rear light", "LIGHT", "4", "13.50", "24");
    await page.getByRole("button", { name: "Add item", exact: true }).click();
    await count("26 inch tube", "TUBE", "2", "4.25", "11.50");
    await checkIncome(0);
    const common = { date, plant, company, storage_location: "Wall", quantity: "1", currency: "USD", tax_rate: "8.25", confirmed: true };
    await post("/books/op/books.counter.sale", {
      ...common, part_id: "LIGHT", receipt_id: "R-LIGHT", unit_price: "24", amount_paid: "25.98", payment: "card",
    });
    await post("/books/op/books.counter.sale", {
      ...common, part_id: "TUBE", receipt_id: "R-TUBE", unit_price: "11.50", amount_paid: "12.45", payment: "cash",
    });
    await checkIncome(17.75);
    await server.authenticatePage(page, "#" + tenant + "/books/reports");
    async function statement(basis: "accrual" | "cash", value: string, filename: string) {
      await page.getByTestId("tab-pnl").click();
      await page.getByTestId("basis-" + basis + "-btn").click();
      await expect(page.getByTestId("pnl-net-income")).toContainText(value);
      await page.getByTestId("pnl-statement").screenshot({ path: info.outputPath(filename) });
    }
    await statement("accrual", "$17.75", "after-sales.png");
    await post("/books/op/books.invoices.credit", {
      company, date, source_receipt_id: "R-LIGHT", credit_id: "CM-LIGHT", customer_name: "Pat Hill", customer_id: "PAT",
      amount: "24", tax_amount: "1.98", rma_restock: { part_id: "LIGHT", quantity: "1", destination: "fg" },
    });
    // The credit returns the light to stock. No cash has been refunded to Pat.
    await checkIncome(7.25, 31.25);
    await page.reload();
    await statement("accrual", "$7.25", "store-credit-accrual.png");
    await statement("cash", "$31.25", "store-credit-cash.png");
    await post("/books/op/books.counter.sale", {
      ...common, part_id: "LIGHT", receipt_id: "R-REPLACEMENT", unit_price: "24", amount_paid: "25.98", payment: "credit",
      credit: { credit_id: "CM-LIGHT", customer_id: "PAT", customer_name: "Pat Hill", available: "25.98", amount: "25.98" },
    });
    await checkIncome(17.75);
    await page.reload();
    await statement("cash", "$17.75", "replacement-cash.png");
    await statement("accrual", "$17.75", "replacement-accrual.png");
    await auditor.assertClean(page);
  } finally {
    await server.stop();
  }
});

test("a pasted stock sheet opens the new store with reviewed costs and counter prices", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const auditor = attachLiveAuditor(page);
    const tenant = "chainline-bicycles", company = "US01", date = todayIsoDate();
    await server.authenticatePage(page, "", "welcome");
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    const form = page.getByTestId("opening-stock");
    const requests: unknown[] = [];
    page.on("request", req => {
      if (req.url().endsWith("/ledger/opening-stock")) requests.push(req.postDataJSON());
    });
    await page.getByTestId("onboarding-choice-own").click();
    await page.getByLabel("Company name").fill("Chainline Bicycles");
    await page.getByLabel("Open in", { exact: true }).selectOption({ label: "Opening stock" });
    await page.screenshot({ path: info.outputPath("setup.png") });
    await button("Create company").click();
    await expect(form).toBeVisible();
    await expect(form.getByRole("button", { name: "Review example" })).toHaveCount(0);
    const data = "SKU,Description,On hand,Cost,Shop sticker\r\n0012,\"Light, rear\",4,13.50,24\r\nAV-26,Tube,2,4.25,11.50";
    await form.locator("input[type=file]").setInputFiles({
      name: "bike-stock.csv", mimeType: "text/csv", buffer: Buffer.from(data + "\r\n0012,Bell,1,8,12"),
    });
    await expect(form).toContainText("Repeats row 2");
    await expect(button("Add 3 items")).toBeDisabled();
    await form.getByLabel("Location for all items").fill("Wall");
    await button("Edit rows").click();
    await form.getByLabel(/paste cells/).fill(data);
    await button("Review stock").click();
    await form.locator("summary").click();
    await form.getByLabel("Selling price").selectOption("4");
    await form.locator("summary").click();
    await expect(form).toContainText("$62.50");
    await expect(form).toContainText("$24.00");
    await expect(form).toContainText("Light, rear");
    expect(requests).toHaveLength(0);
    await page.screenshot({ path: info.outputPath("ready.png") });
    await page.setViewportSize({ width: 390, height: 844 });
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await page.screenshot({ path: info.outputPath("ready-phone.png") });
    const [response] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("/ledger/opening-stock")),
      button("Add 2 items").click(),
    ]);
    expect(response.status(), await response.text()).toBe(201);
    expect(requests).toHaveLength(1);
    await expect(form).toBeHidden();
    const light = page.getByTestId("shelf-row-0012");
    await expect(light).toContainText("Light, rear");
    await expect(page.getByTestId("shelf-row-AV-26")).toContainText("Tube");
    await page.reload();
    await expect(light).toContainText("$24.00");
    await page.screenshot({ path: info.outputPath("stocked-phone.png") });
    await light.getByRole("button", { name: "Sell", exact: true }).click();
    const sell = page.getByRole("dialog", { name: "Counter sale" });
    expect(Number(await sell.getByLabel("Unit price (USD)").inputValue())).toBe(24);
    await page.keyboard.press("Escape");
    await button("Import opening stock").click();
    await form.getByLabel(/paste cells/).fill(data);
    await button("Review stock").click();
    await expect(form).toContainText("Already in the catalog");
    await expect(button("Add 2 items")).toBeDisabled();
    expect(requests).toHaveLength(1);
    const path = "/tenants/" + tenant + "/finance/statements?company=" + company + "&basis=accrual&from=" + date + "&to=" + date;
    const { income_statement } = await server.apiFetch<{ income_statement: { net_income: string } }>(path);
    expect(Number(income_statement.net_income) + 0).toBe(0);
    await auditor.assertClean(page);
  } finally {
    await server.stop();
  }
});
