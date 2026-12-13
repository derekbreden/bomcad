import fs from "node:fs";
import { expect, test } from "@playwright/test";
import {
  attachLiveAuditor,
  captureVisualProof,
  startLiveBomcadServer,
  type LiveBomcadServer,
} from "./helpers/liveServer";

function todayIso(): string {
  const d = new Date();
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

test.use({ video: "off" });

test.describe("Live Server E2E — Customer 4: Greenline Turf & Seasonal Care (local_service)", () => {
  test.describe.configure({ timeout: 120_000 });

  let server: LiveBomcadServer;

  test.beforeAll(async () => {
    server = await startLiveBomcadServer();
    const created = await server.createTenant({
      slug: "greenline-turf",
      legal_name: "Greenline Turf & Seasonal Care LLC",
      company_code: "GLTC",
      business_profile: "local_service",
      currency: "USD",
    });
    expect(created.slug).toBe("greenline-turf");
  });

  test.afterAll(async () => {
    if (server) {
      await server.stop();
    }
  });

  test("full live local_service workflow: zero CNC/SAP clutter, customer+route+visit+addon+photo, Friday Batch Invoicing w/ KS/MO tax persisting across reload, Chase Ink 2050 recon, Books Overview KPIs", async ({
    page,
  }) => {
    const auditor = attachLiveAuditor(page);
    const today = todayIso();

    await server.authenticatePage(page, "#greenline-turf/books/overview");

    await expect(page.getByTestId("topbar-tenant-pill")).toContainText(
      "Greenline Turf & Seasonal Care LLC",
    );
    await expect(page.getByTestId("topbar-profile-pill")).toContainText("Local Service");

    // 1. Verify zero CNC / MD04 / SAP clutter by default
    const areaTabs = page.getByRole("tablist", { name: "Bomcad Areas" });
    await areaTabs.getByRole("tab", { name: "Engineering" }).click();
    await expect(page.locator("aside.sidebar").getByRole("button", { name: /CNC/i })).toHaveCount(0);
    await expect(page.getByTestId("toggle-all-workspaces-btn")).toBeVisible();

    await areaTabs.getByRole("tab", { name: "Operations" }).click();
    await expect(
      page.locator("aside.sidebar").getByRole("button", { name: /Planning \(MD04/i }),
    ).toHaveCount(0);

    await areaTabs.getByRole("tab", { name: "Books" }).click();
    await page.locator("aside.sidebar").getByRole("button", { name: /Reports & CPA/i }).click();
    await expect(page.getByTestId("hana-finance-tab")).toHaveCount(0);

    // 2. Money In: Add KS & MO customers/properties + recurring routes in Service CRM
    await page.locator("aside.sidebar").getByRole("button", { name: /Money In/i }).click();
    await expect(page.getByRole("heading", { name: /Money In/i })).toBeVisible();

    await page.getByRole("button", { name: /Service CRM & Profitability/i }).click();

    // 2a. Add Kansas (taxable 9.1% Overland Park) customer + property
    await page.getByTestId("add-service-customer-btn").click();
    const custDrawer = page.getByTestId("service-customer-drawer");
    await expect(custDrawer).toBeVisible();
    await custDrawer.locator("#crm-cust-id").fill("CUST-HENDERSON");
    await custDrawer.locator("#crm-cust-name").fill("Sarah Henderson");
    await custDrawer.locator("#crm-cust-email").fill("sarah@overlandpark.example");
    await custDrawer.locator("#crm-prop-id").fill("PROP-OP-1");
    await custDrawer.locator("#crm-prop-label").fill("Overland Park Residence");
    await custDrawer.locator("#crm-tax-zone").selectOption("KS-OVERLAND-PARK");
    await custDrawer.locator("#crm-street").fill("9812 W 119th St");
    await custDrawer.locator("#crm-city").fill("Overland Park");
    await custDrawer.locator("#crm-state").fill("KS");
    await custDrawer.locator("#crm-zip").fill("66213");
    await custDrawer.locator("#crm-gate").fill("4821#");
    await custDrawer.locator("#crm-sqft").fill("14500");
    await custDrawer.locator("#crm-mow-ht").fill("3.5");
    await custDrawer.getByLabel("Dog Warning on Property").check();

    const saveCustKsPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.service.customers.upsert") &&
        res.request().method() === "POST",
    );
    await custDrawer.getByRole("button", { name: /Save Customer & Property/i }).click();
    expect((await saveCustKsPromise).status()).toBe(200);
    await expect(custDrawer).toBeHidden();
    await expect(page.locator("main.main-pane")).toContainText("Sarah Henderson");

    // 2b. Add Missouri (tax-exempt lawn care MO-KANSAS-CITY) customer + property
    await page.getByTestId("add-service-customer-btn").click();
    await expect(custDrawer).toBeVisible();
    await custDrawer.locator("#crm-cust-id").fill("CUST-KOWALSKI");
    await custDrawer.locator("#crm-cust-name").fill("Mark Kowalski");
    await custDrawer.locator("#crm-cust-email").fill("mark@brookside.example");
    await custDrawer.locator("#crm-prop-id").fill("PROP-MO-1");
    await custDrawer.locator("#crm-prop-label").fill("Brookside Colonial");
    await custDrawer.locator("#crm-tax-zone").selectOption("MO-KANSAS-CITY");
    await custDrawer.locator("#crm-street").fill("6314 Brookside Blvd");
    await custDrawer.locator("#crm-city").fill("Kansas City");
    await custDrawer.locator("#crm-state").fill("MO");
    await custDrawer.locator("#crm-zip").fill("64113");

    const saveCustMoPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.service.customers.upsert") &&
        res.request().method() === "POST",
    );
    await custDrawer.getByRole("button", { name: /Save Customer & Property/i }).click();
    expect((await saveCustMoPromise).status()).toBe(200);
    await expect(custDrawer).toBeHidden();
    await expect(page.locator("main.main-pane")).toContainText("Mark Kowalski");

    // 2c. Add Recurring Routes for KS ($75) & MO ($65)
    const routeDrawer = page.getByTestId("service-route-drawer");

    await page.getByTestId("add-recurring-route-btn").click();
    await expect(routeDrawer).toBeVisible();
    await routeDrawer.locator("#rt-id").fill("RT-KS-1");
    await routeDrawer.locator("#rt-name").fill("Weekly Mow + Turf Care (OP)");
    await routeDrawer.locator("#rt-cust").fill("CUST-HENDERSON");
    await routeDrawer.locator("#rt-prop").fill("PROP-OP-1");
    await routeDrawer.locator("#rt-cadence").selectOption("weekly");
    await routeDrawer.locator("#rt-start").fill(today);
    await routeDrawer.locator("#rt-price").fill("75.00");
    await routeDrawer.locator("#rt-crew").fill("CREW-1");

    const saveRtKsPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.service.routes.upsert") &&
        res.request().method() === "POST",
    );
    await routeDrawer.getByRole("button", { name: /Save Recurring Route/i }).click();
    expect((await saveRtKsPromise).status()).toBe(200);
    await expect(routeDrawer).toBeHidden();

    await page.getByTestId("add-recurring-route-btn").click();
    await expect(routeDrawer).toBeVisible();
    await routeDrawer.locator("#rt-id").fill("RT-MO-1");
    await routeDrawer.locator("#rt-name").fill("Weekly Mow (Brookside)");
    await routeDrawer.locator("#rt-cust").fill("CUST-KOWALSKI");
    await routeDrawer.locator("#rt-prop").fill("PROP-MO-1");
    await routeDrawer.locator("#rt-cadence").selectOption("weekly");
    await routeDrawer.locator("#rt-start").fill(today);
    await routeDrawer.locator("#rt-price").fill("65.00");
    await routeDrawer.locator("#rt-crew").fill("CREW-1");

    const saveRtMoPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.service.routes.upsert") &&
        res.request().method() === "POST",
    );
    await routeDrawer.getByRole("button", { name: /Save Recurring Route/i }).click();
    expect((await saveRtMoPromise).status()).toBe(200);
    await expect(routeDrawer).toBeHidden();

    // 3. Log completed visits: KS visit with C7 add-on ($35.00) + yard proof photo (`books.service.visits.attach_photo`), plus MO visit
    await page.getByRole("button", { name: /Offline Field Visits/i }).click();
    await page.locator("#visit-route").selectOption("RT-KS-1");
    await page.locator("#visit-date").fill(today);
    await page.locator("#visit-status").selectOption("completed");
    await page.locator("#visit-crew").fill("CREW-1");
    await page.locator("#visit-mins").fill("38");
    await page.getByRole("textbox", { name: "Mileage" }).fill("6.5");

    // Add pinned C7 VisitAddOnLine (`unit_price`)
    await page.getByRole("button", { name: /Add Charge/i }).click();
    await page.getByLabel("Add-on description").fill("Brush & storm branch haul-off");
    await page.getByLabel("Add-on qty").fill("1");
    await page.getByLabel("Add-on unit price").fill("35.00");
    await page.locator("#visit-notes").fill("Back gate latched; fresh 3.5-inch stripes");

    // Route attached photo as Visit Yard Proof (`books.service.visits.attach_photo`)
    await page
      .getByLabel(/Route photo as Visit Yard Proof/i)
      .check();
    const visitPhotoInput = page.locator('input[type="file"][accept="image/*,application/pdf"]');
    const fakeJpeg = Buffer.from("\xff\xd8\xff\xe0GREENLINE_YARD_PROOF_STRIPES\xff\xd9", "latin1");
    await visitPhotoInput.setInputFiles({
      name: "henderson_gate_latched.jpg",
      mimeType: "image/jpeg",
      buffer: fakeJpeg,
    });

    const ksVisitPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.service.visits.record") &&
        res.request().method() === "POST",
    );
    const ksPhotoPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.service.visits.attach_photo") &&
        res.request().method() === "POST",
    );
    await page.getByRole("button", { name: /Record Visit/i }).click();
    const ksVisitResp = await ksVisitPromise;
    expect(ksVisitResp.status()).toBe(200);
    const ksPhotoResp = await ksPhotoPromise;
    expect(ksPhotoResp.status()).toBe(200);

    // Log second completed visit for MO customer (`RT-MO-1`)
    await page.locator("#visit-route").selectOption("RT-MO-1");
    await page.locator("#visit-date").fill(today);
    await page.locator("#visit-status").selectOption("completed");
    await page.locator("#visit-mins").fill("30");
    await page.getByRole("textbox", { name: "Mileage" }).fill("5.0");
    await page.locator("#visit-notes").fill("Brookside lawn mowed & edged");

    const moVisitPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.service.visits.record") &&
        res.request().method() === "POST",
    );
    await page.getByRole("button", { name: /Record Visit/i }).click();
    expect((await moVisitPromise).status()).toBe(200);

    // 4. Trigger Friday Batch Invoicing live & verify KS (9.1% = $10.01) vs MO (0% = $0.00) tax + reload persistence!
    await page.getByRole("button", { name: /Friday Batch Billing/i }).click();
    await expect(page.getByTestId("friday-batch-invoice-btn")).toBeEnabled();
    await expect(page.getByTestId("friday-batch-invoice-btn")).toContainText("2 · $175.00");

    await page.getByTestId("friday-batch-invoice-btn").click();
    const batchPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.service.batch_invoice") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("confirm-friday-batch-btn").click();
    const batchResp = await batchPromise;
    expect(batchResp.status()).toBe(200);
    const batchJson = (await batchResp.json()) as {
      data: {
        invoice_count: number;
        total_subtotal: string;
        total_tax: string;
        total_grand_total: string;
      };
    };
    expect(batchJson.data.invoice_count).toBe(2);
    expect(batchJson.data.total_subtotal).toBe("175.00");
    // KS Overland Park ($75 + $35 = $110 * 9.1% = $10.01) + MO Kansas City ($65 * 0% = $0.00)
    expect(batchJson.data.total_tax).toBe("10.01");

    // Inspect created invoices in Invoices & Credit Memos tab
    await page.getByRole("button", { name: /Invoices & Credit Memos/i }).click();
    await expect(page.locator("main.main-pane")).toContainText("Sarah Henderson");
    await expect(page.locator("main.main-pane")).toContainText("$120.01");
    await expect(page.locator("main.main-pane")).toContainText("Mark Kowalski");
    await expect(page.locator("main.main-pane")).toContainText("$65.00");

    // Capture crisp visual proof screenshot #1: Money In Invoices after Friday Batch
    const moneyInShot = await captureVisualProof(page, "04-greenline-lawn", "moneyin");
    expect(fs.statSync(moneyInShot).size).toBeGreaterThan(5_000);

    // Reload browser page and verify real SQLite WAL persistence across reload!
    await page.reload({ waitUntil: "domcontentloaded" });
    await expect(page.getByRole("tablist", { name: "Bomcad Areas" })).toBeVisible();
    await page.locator("aside.sidebar").getByRole("button", { name: /Money In/i }).click();
    await page.getByRole("button", { name: /Invoices & Credit Memos/i }).click();
    await expect(page.locator("main.main-pane")).toContainText("Sarah Henderson");
    await expect(page.locator("main.main-pane")).toContainText("$120.01");
    await expect(page.locator("main.main-pane")).toContainText("Mark Kowalski");
    await expect(page.locator("main.main-pane")).toContainText("$65.00");

    // 5. Switch to Chase Ink `2050` in BankingReconView & reconcile a credit card line ("Unmatched" -> "Matched")
    await page.locator("aside.sidebar").getByRole("button", { name: /Banking & Recon/i }).click();
    await expect(page.getByTestId("banking-account-select")).toBeVisible();
    await page.getByTestId("banking-account-select").selectOption("2050");
    await expect(page.locator("main.main-pane")).toContainText("Statement Feed — 2050");

    const ccStmtInput = page.locator(
      'input[type="file"][accept=".ofx,.qfx,.qbo,.csv,.jsonl,.json"]',
    );
    const ccImportPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.statements.import") &&
        res.request().method() === "POST",
    );
    await ccStmtInput.setInputFiles({
      name: "Chase_Ink_2026.csv",
      mimeType: "text/csv",
      buffer: Buffer.from(
        `Date,Description,Amount\n${today},QUIKTRIP #0214 OVERLAND PARK,94.18\n`,
        "utf8",
      ),
    });
    const ccImportResp = await ccImportPromise;
    expect(ccImportResp.status()).toBe(200);

    const ccRow = page.locator("tbody tr", { hasText: "QUIKTRIP #0214 OVERLAND PARK" });
    await expect(ccRow).toBeVisible();
    await expect(ccRow).toContainText("Unmatched");

    // Categorize & Match the Chase Ink 2050 charge to Fuel Expense (6400) -> flips cleanly from Unmatched to Matched!
    await ccRow.getByRole("button", { name: /Categorize/i }).click();
    const createMatchDrawer = page.getByTestId("banking-create-match-drawer");
    await expect(createMatchDrawer).toBeVisible();
    await createMatchDrawer.locator("#cat-gl-acct").fill("6400");

    const createMatchPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.statements.create_and_match") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("banking-create-match-confirm-btn").click();
    expect((await createMatchPromise).status()).toBe(200);
    await expect(createMatchDrawer).toBeHidden();

    // Verify status badge flipped cleanly from "Unmatched" -> "Matched"
    await expect(ccRow).toContainText("Matched");
    await expect(ccRow).not.toContainText("Unmatched");

    // Capture crisp visual proof screenshot #2: Chase Ink 2050 Reconciled Banking View
    const bankingShot = await captureVisualProof(page, "04-greenline-lawn", "banking");
    expect(fs.statSync(bankingShot).size).toBeGreaterThan(5_000);

    // 6. Check live BooksOverviewView KPIs reflect real persisted AR ($185.01), Credit Card ($94.18), and Revenue ($175.00)!
    await page.locator("aside.sidebar").getByRole("button", { name: /^Overview$/i }).click();
    await expect(page.getByRole("heading", { name: /Books Overview/i })).toBeVisible();
    await expect(page.locator("main.main-pane")).toContainText("$185.01");
    await expect(page.locator("main.main-pane")).toContainText("2 open invoices");
    await expect(page.locator("main.main-pane")).toContainText("$94.18");
    await expect(page.locator("main.main-pane")).toContainText("Rev $175.00");

    await auditor.assertClean(page);
  });
});
