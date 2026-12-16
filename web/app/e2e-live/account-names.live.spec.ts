import { expect, test } from "@playwright/test";
import { readFile, writeFile } from "node:fs/promises";
import { attachLiveAuditor, startLiveBomcadServer } from "./helpers/liveServer";
import { todayIsoDate } from "../src/lib/format";

test("a receipt and a refund use the same banks as the company's register", async ({ page }) => {
  const server = await startLiveBomcadServer();
  try {
    await server.createTenant({
      slug: "poppy", company_code: "FLOR", legal_name: "Poppy Lane Floral", business_profile: "smb_general",
    });
    const post = (op: string, body: Record<string, unknown>) =>
      server.apiFetch(`/tenants/poppy/books/op/books.${op}`, { method: "POST", body: { company: "FLOR", ...body } });
    await post("accounts.rename", { code: "1100", new_name: "Petal Checking" });
    await post("accounts.create", { code: "1137", name: "Saturday Market", account_type: "asset", role: "bank" });
    await post("accounts.create", { code: "1138", name: "Old Bank", account_type: "asset", role: "bank" });
    await post("accounts.deactivate", { code: "1138", active: false });
    const text = "Blossom Supply\n2026-12-15\nRibbon 41.25\nTotal $41.25";
    await page.setContent(`<pre>${text}</pre>`);
    const image = await page.locator("pre").screenshot();
    const receipt = await post("receipts.ingest", {
      filename: "ribbon.png", mime_type: "image/png", content_base64: image.toString("base64"), raw_text: text,
    });

    await server.authenticatePage(page, "#tenants/poppy/books/banking");
    const banks = page.getByTestId("banking-account-select");
    await expect(banks).toContainText("Petal Checking (1100)");
    await expect(banks).toContainText("Saturday Market (1137)");
    await expect(banks).not.toContainText(/Old Bank|2510|2310/);

    await page.goto(`${server.url}/#tenants/poppy/books/money-out`);
    await page.getByTestId(`approve-receipt-btn-${receipt.receipt_id}`).click();
    const source = page.getByTestId("receipt-paid-from-select");
    await expect(source).toHaveValue("2100");
    await expect(source.locator("option:checked")).toContainText("Accounts Payable");
    await expect(page.getByTestId("confirm-approve-receipt-btn")).toHaveText("Save unpaid bill");
    await expect(source).not.toContainText(/Old Bank|2510|2310|Undeposited|Clearing/);
    await expect(source).toContainText("1137 — Saturday Market");
    await page.setViewportSize({ width: 390, height: 844 });
    await source.selectOption("1100");
    await expect(source.locator("option:checked")).toHaveText("1100 — Petal Checking");
    const review = page.getByTestId("approve-receipt-drawer").locator(".modal-body");
    await expect.poll(() => review.evaluate(el => el.scrollWidth - el.clientWidth)).toBe(0);
    await page.getByRole("button", { name: "Post receipt" }).click();
    await expect(page.getByText(/paid from 1100 — Petal Checking/)).toBeVisible();
    await page.getByTestId(`view-receipt-entry-${receipt.receipt_id}`).click();
    await expect(page.getByTestId("receipt-entry-drawer")).toContainText("1100 — Petal Checking");

    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`${server.url}/#tenants/poppy/books/money-in`);
    await page.getByRole("main").getByRole("button", { name: "More ways to bring money in" }).click();
    await page.getByTestId("credit-memo-btn").click();
    const credit = page.getByTestId("credit-memo-rma-drawer");
    await credit.locator("#cm-action").selectOption("refund");
    await credit.locator("#cm-cust-name").fill("June Green");
    await credit.locator("#cm-amt").fill("14.50");
    await credit.locator("#cm-desc").fill("Returned bud vase");
    const refund = credit.getByRole("button", { name: /Record refund/ });
    await expect(refund).toBeDisabled();
    await credit.getByLabel("Refund from").selectOption({ label: "1137 — Saturday Market" });
    await refund.click();
    await expect(credit).not.toBeVisible();

    for (const [code, name, value] of [["1100", "Petal Checking", "41.25"], ["1137", "Saturday Market", "14.50"]]) {
      const journal = await server.apiFetch<{ entries: { lines: unknown[] }[] }>(
        `/tenants/poppy/finance/journal?company=FLOR&account=${code}`,
      );
      expect(journal.entries).toHaveLength(1);
      expect(journal.entries[0].lines).toContainEqual(
        expect.objectContaining({ account: code, account_name: name, credit: value }),
      );
    }
  } finally {
    await server.stop();
  }
});

test("the store's names and stock balances follow the statements into print and CSV", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ ownerDisplayName: "Noor Shah" });
  try {
    const audit = attachLiveAuditor(page);
    const company = "US01", date = todayIsoDate();
    await server.createTenant({ slug: "poppy-pin", company_code: company, legal_name: "Poppy & Pin Fabrics", business_profile: "smb_general" });
    const post = (path: string, fields: object) =>
      server.apiFetch("/tenants/poppy-pin/" + path, { method: "POST", body: { company, ...fields } });
    for (const [code, new_name] of [["1100", "Poppy & Pin checking"], ["1120", "Front counter till"], ["4300", "Alterations"]]) {
      await post("books/op/books.accounts.rename", { code, new_name });
    }
    await post("books/op/books.journal.post", {
      date: (Number(date.slice(0, 4)) - 1) + "-12-31", entry_id: "HEMS", memo: "Hemming",
      lines: [{ account: "1100", debit: "125.00" }, { account: "4300", credit: "125.00" }],
    });
    await post("master/items", {
      id: "PINS", name: "Quilting pins", sku: "PINS", base_unit: "ea", kind: "purchased",
      standard_unit_cost_6dp: "7.10", default_sell_price: "12",
    });
    const shelf = { plant: "US01-01", part_id: "PINS", storage_location: "Counter" };
    await post("ledger/movements", {
      ...shelf, movement_type: "561", unit: "ea", qty: "4", expected_on_hand: "0", expected_reserved: "0",
      unit_cost: "7.10", posting_date: date, reference: "OPEN", reason: "Opening stock",
    });
    await post("books/op/books.counter.sale", {
      ...shelf, date, receipt_id: "PINS-CASH", confirmed: true, currency: "USD",
      quantity: "1", unit_price: "12", payment: "cash", tax_rate: "7.5", amount_paid: "12.90",
    });
    await server.authenticatePage(page, "#poppy-pin/books/reports");
    const tab = (name: string) => page.getByRole("tab", { name, exact: true }).click();
    const csv = async (button: string) => {
      const [download] = await Promise.all([page.waitForEvent("download"), page.getByTestId(button).click()]);
      const file = info.outputPath(download.suggestedFilename());
      await download.saveAs(file);
      return readFile(file, "utf8");
    };
    const printed = async (button: string) => {
      await page.getByTestId(button).click();
      const { text, html } = await page.locator("iframe").last().evaluate(frame => {
        const doc = (frame as HTMLIFrameElement).contentDocument!;
        return { text: doc.body.innerText, html: doc.documentElement.outerHTML };
      });
      await writeFile(info.outputPath(button + ".html"), "<!doctype html>" + html);
      return text;
    };
    await tab("Balance Sheet");
    await page.getByTestId("basis-accrual-btn").click();
    const sheet = page.getByTestId("balance-sheet-statement");
    const account = (code: string) => sheet.getByRole("row").filter({ has: page.getByRole("cell", { name: code, exact: true }) });
    await expect(account("1300")).toContainText("Raw Material Inventory");
    await expect(account("1300")).toContainText("$21.30");
    await expect(account("1120")).toContainText("Front counter till");
    await expect(sheet).not.toContainText("Long-Term Liabilities");
    await page.screenshot({ path: info.outputPath("balance-sheet.png") });
    const balances = await csv("bs-export-csv-btn");
    expect(balances).toContain("Current Assets,1300,Raw Material Inventory,21.30");
    expect(balances).toContain("Current Assets,1120,Front counter till,12.90");
    const paper = await printed("bs-print-btn");
    expect(paper).toContain("Raw Material Inventory");
    expect(paper).toContain("Front counter till");
    const desktop = page.viewportSize()!;
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(account("1300")).toContainText("Raw Material Inventory");
    await page.screenshot({ path: info.outputPath("phone.png") });
    await expect.poll(() => sheet.locator(".table-wrap").evaluate(el => el.scrollWidth - el.clientWidth)).toBe(0);
    const [bundle] = await Promise.all([
      page.waitForEvent("download"),
      page.getByRole("button", { name: "Download CPA package" }).click(),
    ]);
    expect(bundle.suggestedFilename()).toMatch(/\.zip$/);
    await bundle.saveAs(info.outputPath(bundle.suggestedFilename()));
    await page.setViewportSize(desktop);
    await account("1300").getByRole("button", { name: "Raw Material Inventory" }).press("Enter");
    await expect(page.getByTestId("properties-inspector")).toContainText("Raw Material Inventory");
    await page.getByRole("button", { name: "View in General Ledger" }).click();
    await expect(page.getByTestId("gl-account-select")).toHaveValue("1300");
    const register = page.getByTestId("gl-account-balance-strip");
    await expect(register).toContainText("Raw Material Inventory");
    await expect(register).toContainText("$21.30");
    await expect(page.getByRole("button", { name: "Reverse", exact: true })).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("inventory-register.png") });
    expect(await csv("gl-export-csv-btn")).toContain(",1300,Raw Material Inventory,");

    await tab("Cash Flow");
    const flow = page.getByTestId("cash-flow-statement");
    await expect(flow).toContainText("Poppy & Pin checking (1100)");
    await flow.screenshot({ path: info.outputPath("cash-flow.png") });
    expect(await csv("cf-export-csv-btn")).toContain("Poppy & Pin checking (1100),125.00");
    expect(await printed("cf-print-btn")).toContain("Poppy & Pin checking (1100)");

    await tab("Profit & Loss");
    await page.getByTestId("tax-year-all-btn").click();
    await expect(page.getByTestId("pnl-statement")).toContainText("Alterations");
    await page.screenshot({ path: info.outputPath("multi-year.png") });
    expect(await csv("pnl-export-csv-btn")).toContain("Revenue,4300,Alterations,125.00");
    expect(await printed("pnl-print-btn")).toContain("Alterations");
    await audit.assertClean(page);
  } finally {
    await server.stop();
  }
});
