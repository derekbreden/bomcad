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

test.describe("Greenline Turf & Seasonal Care", () => {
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

  test("Bill completed visits, review taxes per property and match a credit card charge", async ({ page }) => {
    const auditor = attachLiveAuditor(page);
    const today = todayIso();
    await server.authenticatePage(page, "#greenline-turf/books/overview");
    const company = page.getByRole("combobox", { name: "Company scope selector" });
    await expect(company).toHaveValue("greenline-turf");
    await expect(company.locator("option:checked")).toHaveText("Greenline Turf & Seasonal Care LLC");
    const books = page.getByRole("navigation", { name: "Books destinations" });
    await expect(books.getByRole("button", { name: /CNC|Planning|MD04|SAP/ })).toHaveCount(0);
    await books.getByRole("button", { name: "All studios" }).click();
    await page.getByTestId("studio-tickets").click();
    const work = page.getByRole("navigation", { name: "Tickets destinations" });
    await expect(work.getByRole("button", { name: "Jobs" })).toBeVisible();
    await work.getByRole("button", { name: "All studios" }).click();
    await page.getByTestId("studio-books").click();
    await books.getByRole("button", { name: "Reports & CPA" }).click();
    await expect(page.getByRole("tab", { name: "Profit & Loss", selected: true })).toBeVisible();
    await expect(page.getByRole("tab", { name: "Schedule F" })).toHaveCount(0);
    await expect(page.getByTestId("hana-finance-tab")).toHaveCount(0);

    const main = page.getByRole("main");
    await books.getByRole("button", { name: "Money In" }).click();
    await main.getByRole("button", { name: "Routes and profit" }).click();

    const properties = [
      {
        customer: "Sarah Henderson", email: "sarah@overlandpark.example", label: "Overland Park Residence",
        zone: "KS-OVERLAND-PARK", street: "9812 W 119th St", city: "Overland Park", state: "KS", zip: "66213",
        route: "Weekly Mow + Turf Care (OP)", price: "75.00",
      },
      {
        customer: "Mark Kowalski", email: "mark@brookside.example", label: "Brookside Colonial",
        zone: "MO-KANSAS-CITY", street: "6314 Brookside Blvd", city: "Kansas City", state: "MO", zip: "64113",
        route: "Weekly Mow (Brookside)", price: "65.00",
      },
    ];
    const post = (op: string) => page.waitForResponse(res =>
      res.url().endsWith("/books/op/books." + op) && res.request().method() === "POST");
    const customer = page.getByTestId("service-customer-drawer");
    for (const property of properties) {
      await page.getByTestId("add-service-customer-btn").click();
      await customer.locator("#crm-cust-name").fill(property.customer);
      await customer.locator("#crm-cust-email").fill(property.email);
      await customer.locator("#crm-prop-label").fill(property.label);
      await customer.locator("#crm-tax-zone").selectOption(property.zone);
      await customer.locator("#crm-street").fill(property.street);
      await customer.locator("#crm-city").fill(property.city);
      await customer.locator("#crm-state").fill(property.state);
      await customer.locator("#crm-zip").fill(property.zip);
      if (property.state === "KS") {
        await customer.locator("#crm-gate").fill("4821#");
        await customer.locator("#crm-sqft").fill("14500");
        await customer.locator("#crm-mow-ht").fill("3.5");
        await customer.getByLabel("Dog on the property").check();
      }
      const [saved] = await Promise.all([
        post("service.customers.upsert"), customer.getByRole("button", { name: "Save customer" }).click(),
      ]);
      expect(saved.status()).toBe(200);
      await expect(customer).toBeHidden();
      const row = main.getByRole("row", { name: property.customer });
      await expect(row).toContainText(property.label);
      await expect(row).toContainText(property.zone);
    }

    for (const dismiss of await page.getByRole("button", { name: "Dismiss notification" }).all()) {
      if (await dismiss.isVisible()) await dismiss.click();
    }
    const booking = page.getByTestId("schedule-visit");
    const visitIds: string[] = [];
    const firstDay = page.getByLabel("Selected day");
    for (const [index, property] of properties.entries()) {
      const row = main.getByRole("row").filter({ hasText: property.label, has: page.getByRole("button", { name: "Schedule", exact: true }) });
      await row.getByRole("button", { name: "Schedule", exact: true }).click();
      await expect(booking.getByLabel("Customer", { exact: true })).toHaveValue(property.customer + " · " + property.email);
      await expect(booking.getByLabel("Service location").locator("option:checked")).toContainText(property.label);
      await booking.getByLabel("Job name").fill(property.route);
      await booking.getByLabel("Agreed price per visit").fill(property.price);
      await booking.getByLabel("Taxable service").setChecked(property.state === "KS");
      await booking.getByLabel("Visit date").fill(today);
      const time = index ? "10:30" : "08:15";
      await booking.getByLabel("Start time").fill(time);
      await expect(booking.getByLabel("Repeat")).toHaveValue("weekly");
      await booking.getByLabel("Total visits").fill("4");
      if (index) await booking.getByRole("combobox", { name: "Assigned to" }).selectOption("CREW-1");
      else await booking.getByRole("textbox", { name: "Assigned to" }).fill("CREW-1");
      if (!index) await captureVisualProof(page, "04-greenline-lawn", "book-visits");
      const [saved] = await Promise.all([
        post("service.visits.schedule"), booking.getByRole("button", { name: "Schedule 4 visits" }).click(),
      ]);
      expect(saved.status()).toBe(200);
      const { data: visit } = await saved.json();
      visitIds.push(visit.visit_id);
      expect(saved.request().postDataJSON()).toMatchObject({
        taxable: property.state === "KS", repeat: { count: 4, cadence: "weekly" },
        crew_id: "CREW-1", visit_date: today, start_time: time + ":00",
      });
      await expect(firstDay).toHaveValue(today);
      await expect(page.getByLabel("Filter by crew")).toHaveValue("CREW-1");
      const stop = main.getByRole("button").filter({ hasText: property.route });
      await expect(stop).toContainText(property.customer);
      if (!index) {
        await main.getByRole("button", { name: "Next week" }).click();
        await expect(stop).toContainText("8:15 AM");
        await main.getByRole("checkbox", { name: "Move Sarah Henderson" }).check();
        const target = await main.getByLabel("Move to").inputValue();
        const [moved] = await Promise.all([
          post("service.visits.move"), main.getByRole("button", { name: "Move 1 visit" }).click(),
        ]);
        expect(moved.status()).toBe(200);
        expect(moved.request().postDataJSON().visits).not.toContainEqual(expect.objectContaining({visit_id:visit.visit_id}));
        await expect(firstDay).toHaveValue(target);
        await expect(stop).toContainText(property.customer);
        await captureVisualProof(page, "04-greenline-lawn", "rain-date");
        await main.getByRole("button", { name: "Today" }).click();
      }
      await expect(firstDay).toHaveValue(today);
      await stop.click();
      const [finished] = await Promise.all([
        post("service.visits.complete"), main.getByRole("button", { name: "Complete visit" }).click(),
      ]);
      expect(finished.status()).toBe(200);
      expect(finished.request().postDataJSON().visit_id).toBe(visit.visit_id);
      await work.getByRole("button", { name: "All studios" }).click();
      await page.getByTestId("studio-books").click();
      await books.getByRole("button", { name: "Money In" }).click();
      await main.getByRole("button", { name: "Routes and profit" }).click();
      await expect(row).toContainText("3 visits");
    }
    expect(new Set(visitIds).size).toBe(2);
    await expect(main.getByRole("heading", { name: "Visit history · 2" })).toBeVisible();
    await captureVisualProof(page, "04-greenline-lawn", "locations");
    const viewport = page.viewportSize()!;
    await page.setViewportSize({ width: 390, height: 844 });
    const nextVisit = main.getByRole("button", { name: /8:15 AM/ });
    await expect(nextVisit).toBeInViewport();
    await captureVisualProof(page, "04-greenline-lawn", "locations-phone");
    await page.setViewportSize(viewport);

    await page.getByRole("button", { name: "Field visits" }).click();
    await page.locator("#visit-route").selectOption("job:" + visitIds[0]);
    await expect(page.locator("#visit-crew")).toHaveValue("CREW-1");
    await page.locator("#visit-mins").fill("38");
    await page.getByRole("textbox", { name: "Mileage" }).fill("6.5");

    await page.getByRole("button", { name: /Add Charge/i }).click();
    await page.getByLabel("Add-on description").fill("Brush & storm branch haul-off");
    await page.getByLabel("Add-on qty").fill("1");
    await page.getByLabel("Add-on unit price").fill("35.00");
    await page.locator("#visit-notes").fill("Back gate latched; fresh 3.5-inch stripes");

    await page.getByLabel("Save attachment as").selectOption("visit_proof");
    const visitPhotoInput = page.locator('form input[type="file"][accept="image/*"]');
    const fakeJpeg = Buffer.from("\xff\xd8\xff\xe0GREENLINE_YARD_PROOF_STRIPES\xff\xd9", "latin1");
    await visitPhotoInput.setInputFiles({
      name: "henderson_gate_latched.jpg",
      mimeType: "image/jpeg",
      buffer: fakeJpeg,
    });

    const record = page.getByRole("button", { name: "Save crew details" });
    const [visit, proof] = await Promise.all([
      post("service.visits.record"), post("service.visits.attach_photo"), record.click(),
    ]);
    expect(visit.status()).toBe(200);
    expect(proof.status()).toBe(200);

    expect(visit.request().postDataJSON().visit_id).toBe(visitIds[0]);
    await page.locator("#visit-route").selectOption("job:" + visitIds[1]);
    await page.locator("#visit-mins").fill("30");
    await page.getByRole("textbox", { name: "Mileage" }).fill("5.0");
    await page.locator("#visit-notes").fill("Brookside lawn mowed & edged");

    const [secondVisit] = await Promise.all([post("service.visits.record"), record.click()]);
    expect(secondVisit.status()).toBe(200);
    expect(secondVisit.request().postDataJSON().visit_id).toBe(visitIds[1]);

    await main.getByRole("button", { name: "Friday billing" }).click();
    await expect(main).toContainText("2 visits · $175.00");
    await main.getByRole("button", { name: "Bill 2 visits" }).click();
    const [batch] = await Promise.all([post("service.batch_invoice"), page.getByTestId("confirm-friday-batch-btn").click()]);
    expect(batch.status()).toBe(200);
    const { data } = await batch.json();
    expect(data).toMatchObject({
      invoice_count: 2, billed_visit_count: 2, total_subtotal: "175.00", total_tax: "10.01", total_grand_total: "185.01",
    });
    expect(data.invoices).toEqual(expect.arrayContaining([
      expect.objectContaining({ customer_name: "Sarah Henderson", tax_amount: "10.01", grand_total: "120.01" }),
      expect.objectContaining({ customer_name: "Mark Kowalski", tax_amount: expect.stringMatching(/^0(\.0+)?$/), grand_total: "65.00" }),
    ]));
    async function verifyInvoices() {
      await main.getByRole("button", { name: "Invoices", exact: true }).click();
      await expect(main.getByRole("row", { name: /Sarah Henderson/ })).toContainText("$120.01");
      await expect(main.getByRole("row", { name: /Mark Kowalski/ })).toContainText("$65.00");
    }
    await verifyInvoices();

    const moneyInShot = await captureVisualProof(page, "04-greenline-lawn", "moneyin");
    expect(fs.statSync(moneyInShot).size).toBeGreaterThan(5_000);

    await page.reload({ waitUntil: "domcontentloaded" });
    await expect(company).toHaveValue("greenline-turf");
    await books.getByRole("button", { name: "Money In" }).click();
    await verifyInvoices();

    await books.getByRole("button", { name: "Checkbook & Bank" }).click();
    await page.getByRole("tab", { name: "Bank feed" }).click();
    await page.getByTestId("banking-account-select").selectOption("2050");
    await expect(main).toContainText("Statement Feed — 2050");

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
    await expect(ccRow).toContainText("To match");

    await ccRow.getByRole("button", { name: /Categorize/i }).click();
    const createMatchDrawer = page.getByTestId("banking-create-match-drawer");
    await expect(createMatchDrawer).toBeVisible();
    await createMatchDrawer.locator("#cat-gl-acct").fill("6400");
    await createMatchDrawer.locator("#cat-gl-acct").press("Enter");

    const createMatchPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.statements.create_and_match") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("banking-create-match-confirm-btn").click();
    expect((await createMatchPromise).status()).toBe(200);
    await expect(createMatchDrawer).toBeHidden();

    await expect(ccRow).toContainText("Matched");
    await expect(ccRow).not.toContainText("To match");
    await expect(page.getByTestId("checkbook-current-balance")).toContainText("$94.18");

    const bankingShot = await captureVisualProof(page, "04-greenline-lawn", "banking");
    expect(fs.statSync(bankingShot).size).toBeGreaterThan(5_000);

    await page.getByTestId("sidebar-books.overview").click();
    await expect(main.getByRole("heading", { name: "Books overview" })).toBeVisible();
    const unpaid = page.getByTestId("books-attention");
    await expect(unpaid).toContainText("$185.01");
    await expect(unpaid).toContainText("2 invoices unpaid");
    const income = page.getByTestId("books-year");
    await expect(income).toContainText("Accrual basis");
    await expect(income.getByRole("row", { name: /^Income / })).toContainText("$175.00");
    await expect(income.getByRole("row", { name: /^Expenses / })).toContainText("$94.18");
    await expect(page.getByTestId("books-net-income")).toContainText("$80.82");
    await books.getByRole("button", { name: "Reports & CPA" }).click();
    await page.getByTestId("basis-accrual-btn").click();
    await expect(main.getByRole("row", { name: /Total Revenue/ })).toContainText("$175.00");
    await expect(main.getByRole("row", { name: /Total Operating Expenses/ })).toContainText("$94.18");

    await auditor.assertClean(page);
  });

  test("Add a field service company and return to it after reloading", async ({ page }) => {
    const auditor = attachLiveAuditor(page);
    await server.authenticatePage(page, "#greenline-turf/books/money-in");
    await page.getByRole("button", { name: "Add a company" }).click();
    const dialog = page.getByRole("dialog", { name: "Add a company" });
    await dialog.getByRole("radio", { name: /^Field service/ }).click();
    await dialog.getByLabel("Company name").fill("Devon Lawn & Turf LLC");
    const [created] = await Promise.all([
      page.waitForResponse(res => res.url().endsWith("/api/tenants") && res.request().method() === "POST"),
      dialog.getByRole("button", { name: "Add company" }).click(),
    ]);
    expect(created.ok()).toBe(true);
    expect(created.request().postDataJSON().business_profile).toBe("local_service");
    await expect(dialog).toBeHidden();
    const company = page.getByLabel("Company scope selector");
    await expect(company.locator("option:checked")).toHaveText("Devon Lawn & Turf LLC");
    await page.reload();
    await expect(company.locator("option:checked")).toHaveText("Devon Lawn & Turf LLC");
    await page.getByRole("navigation", { name: "Books destinations" }).getByRole("button", { name: "Money In" }).click();
    await expect(page.getByRole("button", { name: "Friday billing" })).toBeVisible();
    await expect(page.getByTestId("friday-batch-invoice-btn")).toBeDisabled();
    await auditor.assertClean(page);
  });
});
