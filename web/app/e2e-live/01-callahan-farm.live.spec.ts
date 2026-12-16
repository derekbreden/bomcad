import fs from "node:fs";
import { expect, test } from "@playwright/test";
import {
  attachLiveAuditor,
  captureVisualProof,
  startLiveBomcadServer,
  type LiveBomcadServer,
} from "./helpers/liveServer";

const MESSY_QBD_GL_CSV = `Callahan Creek Grain & Cattle LLC
General Ledger
January through December 2026

,Type,Date,Num,Name,Memo,Split,Amount,Balance
1100 · Pinnacle Operating Checking,,,,,,,,
,Check,03/05/2026,,Custer Public Power,Center pivot electric,6300 · Farm Utilities,-842.15,99157.85
,Check,03/05/2026,ACH,Farm Credit Services,LOC interest auto-draft,6215 · Interest - Operating LOC,-1250.00,97907.85
,Check,03/05/2026,ACH,Pinnacle Bank,Monthly wire fee,6290 · Bank Charges,-35.00,97872.85
,Deposit,03/10/2026,,Cargill Grain,Opening corn wire,4010 · Grain Sales,48500.00,146372.85
Total 1100 · Pinnacle Operating Checking,,,,,,,46372.85,146372.85
2100 · Accounts Payable,,,,,,,,
,Bill,03/15/2026,INV-FC-101,Frontier Co-op,Spring crop inputs,-SPLIT-,50500.00,50500.00
Total 2100 · Accounts Payable,,,,,,,50500.00,50500.00
4010 · Grain Sales,,,,,,,,
,Deposit,03/10/2026,,Cargill Grain,Opening corn wire,1100 · Pinnacle Operating Checking,48500.00,48500.00
Total 4010 · Grain Sales,,,,,,,48500.00,48500.00
6100 · Crop Inputs,,,,,,,,
  6110 · Chemicals,,,,,,,,
,Bill,03/15/2026,INV-FC-101,Frontier Co-op,Atrazine & Roundup,2100 · Accounts Payable,9500.00,9500.00
  Total 6110 · Chemicals,,,,,,,9500.00,9500.00
  6170 · Fertilizer,,,,,,,,
,Bill,03/15/2026,INV-FC-101,Frontier Co-op,Anhydrous ammonia,2100 · Accounts Payable,22600.00,22600.00
  Total 6170 · Fertilizer,,,,,,,22600.00,22600.00
  6260 · Seed,,,,,,,,
,Bill,03/15/2026,INV-FC-101,Frontier Co-op,Hybrid corn seed,2100 · Accounts Payable,18400.00,18400.00
  Total 6260 · Seed,,,,,,,18400.00,18400.00
Total 6100 · Crop Inputs,,,,,,,50500.00,50500.00
6215 · Interest - Operating LOC,,,,,,,,
,Check,03/05/2026,ACH,Farm Credit Services,LOC interest auto-draft,1100 · Pinnacle Operating Checking,1250.00,1250.00
Total 6215 · Interest - Operating LOC,,,,,,,1250.00,1250.00
6290 · Bank Charges,,,,,,,,
,Check,03/05/2026,ACH,Pinnacle Bank,Monthly wire fee,1100 · Pinnacle Operating Checking,35.00,35.00
Total 6290 · Bank Charges,,,,,,,35.00,35.00
6300 · Farm Utilities,,,,,,,,
,Check,03/05/2026,,Custer Public Power,Center pivot electric,1100 · Pinnacle Operating Checking,842.15,842.15
Total 6300 · Farm Utilities,,,,,,,842.15,842.15
TOTAL,,,,,,,0.00,
`;

const QBO_JSON_EXPORT = JSON.stringify(
  {
    Account: [
      { Id: "1", AcctNum: "1100", Name: "Operating Checking", AccountType: "Bank", Active: true },
      { Id: "2", AcctNum: "1200", Name: "Accounts Receivable", AccountType: "Accounts Receivable", Active: true },
      { Id: "3", AcctNum: "2050", Name: "Ag Visa Credit Card", AccountType: "Credit Card", Active: true },
      { Id: "4", AcctNum: "2100", Name: "Accounts Payable", AccountType: "Accounts Payable", Active: true },
      { Id: "5", AcctNum: "4010", Name: "Grain Sales", AccountType: "Income", Active: true },
      { Id: "6", AcctNum: "6110", Name: "Chemicals", AccountType: "Expense", Active: true },
      { Id: "7", AcctNum: "6310", Name: "Veterinary", AccountType: "Expense", Active: true },
    ],
    Customer: [
      {
        Id: "100",
        DisplayName: "Aurora Grain Co-op",
        PrimaryEmailAddr: { Address: "grain@aurora.example" },
      },
    ],
    Vendor: [
      {
        Id: "200",
        DisplayName: "Dr. Pat Miller DVM",
        Vendor1099: true,
        TaxIdentifier: "47-8811223",
      },
      { Id: "201", DisplayName: "Frontier Co-op", Vendor1099: false },
    ],
    Invoice: [
      {
        Id: "QBO-INV-1",
        DocNumber: "AG-2026-01",
        TxnDate: "2026-03-18",
        DueDate: "2026-04-02",
        CustomerRef: { value: "100", name: "Aurora Grain Co-op" },
        TotalAmt: 12000.0,
        Line: [
          {
            Amount: 12000.0,
            DetailType: "SalesItemLineDetail",
            Description: "Custom combining",
            SalesItemLineDetail: { AccountRef: { value: "5", name: "Grain Sales" } },
          },
        ],
      },
    ],
    Payment: [
      {
        Id: "QBO-PMT-1",
        PaymentRefNum: "WIRE-44",
        TxnDate: "2026-03-22",
        TotalAmt: 12000.0,
        CustomerRef: { value: "100", name: "Aurora Grain Co-op" },
        DepositToAccountRef: { value: "1", name: "Operating Checking" },
        Line: [{ Amount: 12000.0, LinkedTxn: [{ TxnId: "QBO-INV-1", TxnType: "Invoice" }] }],
      },
    ],
    Purchase: [
      {
        Id: "QBO-PUR-1",
        DocNumber: "VISA-19",
        TxnDate: "2026-03-27",
        PaymentType: "CreditCard",
        AccountRef: { value: "3", name: "Ag Visa Credit Card" },
        EntityRef: { value: "200", name: "Dr. Pat Miller DVM", type: "Vendor" },
        TotalAmt: 680.0,
        Line: [
          {
            Amount: 680.0,
            Description: "Spring vaccination syringes",
            AccountBasedExpenseLineDetail: { AccountRef: { value: "7", name: "Veterinary" } },
          },
        ],
      },
    ],
  },
  null,
  2,
);

test.describe("Callahan Creek Grain & Cattle LLC", () => {
  test.describe.configure({ timeout: 120_000 });
  test.use({ viewport: { width: 1440, height: 1080 } });

  let server: LiveBomcadServer;

  test.beforeAll(async () => {
    server = await startLiveBomcadServer();
    const created = await server.createTenant({
      slug: "callahan-farm",
      legal_name: "Callahan Creek Grain & Cattle LLC",
      company_code: "CCGC",
      business_profile: "ag_farm",
      currency: "USD",
    });
    expect(created.slug).toBe("callahan-farm");
    expect(created.coa_accounts_seeded).toBeGreaterThanOrEqual(40);
  });

  test.afterAll(async () => {
    if (server) {
      await server.stop();
    }
  });

  test("Find a deposit by payer after saving a separate memo and farm details", async ({ page }) => {
    await server.createTenant({
      slug: "orchard-sales", company_code: "FRUT", legal_name: "Orchard Sales", business_profile: "ag_farm",
    });
    await server.authenticatePage(page, "#orchard-sales/books/banking");
    await page.getByTestId("checkbook-record-deposit-btn").click();
    await page.getByLabel("Received From").fill("Orchard stand");
    await page.getByLabel("Description / Memo").fill("Sweet cider");
    await page.locator("#cb-dep-amt-0").fill("285");
    await page.locator("#cb-dep-ent-0").fill("Apples");
    await page.locator("#cb-dep-field-0").fill("East");
    const posted = page.waitForResponse(r => r.url().endsWith("/books.journal.post"));
    await page.getByTestId("checkbook-record-deposit-submit").click();
    const response = await posted;
    expect(response.ok()).toBeTruthy();
    const custom = { payee: "Orchard stand" };
    expect(response.request().postDataJSON().lines).toMatchObject([
      { debit: "285.00", dimensions: { custom } },
      { credit: "285.00", dimensions: { custom, enterprise: "Apples", field_tract: "East" } },
    ]);
    await page.reload();
    await page.getByPlaceholder("Search register…").fill("Orchard stand");
    const row = page.getByTestId("checkbook-register-table").locator("tr.register-entry");
    await expect(row).toHaveCount(1);
    await expect(row).toContainText("Orchard stand");
    await expect(row).toContainText("Sweet cider");
    await expect(row).toContainText("285.00");
  });

  test("Import farm books, pay a bill by check, post payroll and export Schedule F", async ({ page }) => {
    const auditor = attachLiveAuditor(page);
    await page.clock.setFixedTime(new Date("2026-12-15T12:00:00Z"));
    await server.authenticatePage(page, "#callahan-farm/books/overview");
    const company = page.getByRole("combobox", { name: "Company scope selector" });
    await expect(company).toHaveValue("callahan-farm");
    await expect(company.locator("option:checked")).toHaveText("Callahan Creek Grain & Cattle LLC");

    const books = page.getByRole("navigation", { name: "Books destinations" });
    await expect(books.getByRole("button", { name: /CNC|Planning|MD04/ })).toHaveCount(0);
    await expect(books.getByRole("button", { name: "Equipment, Loans & Tax" })).toBeVisible();
    await books.getByRole("button", { name: "All studios" }).click();
    await page.getByTestId("studio-cad").click();
    await expect(page.getByRole("navigation", { name: "CAD destinations" }).getByRole("button", { name: /CNC/ })).toBeVisible();
    await page.getByRole("button", { name: "All studios" }).click();
    await page.getByTestId("start-inventory").click();
    await expect(page.getByRole("button", { name: "Planning & MRP" })).toBeVisible();
    await expect(company).toHaveValue("callahan-farm");

    await page.getByRole("button", { name: "Integrations & Import" }).click();
    await expect(page.getByRole("heading", { name: "Integrations & Migration Import" })).toBeVisible();
    await expect(page.getByTestId("hana-sandbox-tab")).toHaveCount(0);

    const importFile = page.getByLabel("Import QuickBooks Export");
    const preview = page.getByTestId("migration-dry-run-panel");
    const migration = () => page.waitForResponse(res =>
      res.url().includes("/api/tenants/callahan-farm/migrations/quickbooks") && res.request().method() === "POST");
    for (const file of [
      { name: "Callahan_GL_2026.csv", mimeType: "text/csv", buffer: Buffer.from(MESSY_QBD_GL_CSV) },
      { name: "Callahan_QBO_2026.json", mimeType: "application/json", buffer: Buffer.from(QBO_JSON_EXPORT) },
    ]) {
      const [dryRun] = await Promise.all([migration(), importFile.setInputFiles(file)]);
      expect(dryRun.status()).toBe(200);
      expect(dryRun.request().postDataJSON().commit).toBe(false);
      await expect(preview).toContainText("Ready to Commit");
      const [commit] = await Promise.all([migration(), page.getByTestId("commit-migration-btn").click()]);
      expect(commit.status()).toBe(200);
      expect(commit.request().postDataJSON().commit).toBe(true);
      await expect(preview).toContainText("Committed");
      await expect(page.getByTestId("migration-import-log")).toContainText("QuickBooks migration committed to ledger");
    }

    await page.getByTestId("studio-books").click();
    await books.getByRole("button", { name: /Money Out/i }).click();
    await expect(page.getByRole("heading", { name: /Money Out/i })).toBeVisible();

    await page.getByTestId("new-vendor-bill-btn").click();
    const billDrawer = page.getByTestId("new-vendor-bill-drawer");
    await expect(billDrawer).toBeVisible();

    await billDrawer.locator("#vb-ref").fill("FC-INV-8821");
    await billDrawer.locator("#vb-date").fill("2026-04-10");
    await billDrawer.locator("#vb-due").fill("2026-05-10");
    await billDrawer.locator("#vb-vendor-name").fill("Frontier Co-op");
    await billDrawer.locator("#vb-desc").fill("Spring seed & chemical inputs");

    await billDrawer.locator("#vb-acct-0").fill("6260");
    await billDrawer.locator("#vb-amt-0").fill("14200.00");
    await billDrawer.locator("#vb-memo-0").fill("DKC Hybrid Seed Corn");
    await billDrawer.locator("#vb-ent-0").fill("CORN-2026");

    await billDrawer.getByRole("button", { name: /Add Line/i }).click();
    await billDrawer.locator("#vb-acct-1").fill("6110");
    await billDrawer.locator("#vb-amt-1").fill("4500.00");
    await billDrawer.locator("#vb-memo-1").fill("Atrazine & Roundup");
    await billDrawer.locator("#vb-ent-1").fill("CORN-2026");

    const postBillResp = page.waitForResponse(
      (res) =>
        res.url().includes("/api/tenants/callahan-farm/books/op/books.bills.record") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("submit-vendor-bill-btn").click();
    expect((await postBillResp).status()).toBe(200);
    await expect(billDrawer).toBeHidden();
    await expect(page.getByRole("main")).toContainText("FC-INV-8821");
    await expect(page.getByRole("main")).toContainText("$18,700.00");

    await page.getByTestId("tab-checks").click();
    await page.getByRole("button", { name: /Pay bills/ }).click();
    await page.locator("#chk-num").fill("1055");
    await page.locator("#chk-date").fill("2026-04-18");

    const billCheckboxLabel = page.locator("label", { hasText: "FC-INV-8821" });
    await expect(billCheckboxLabel).toBeVisible();
    await billCheckboxLabel.locator('input[type="checkbox"]').check();
    await expect(page.getByRole("status").filter({ hasText: "Pay Frontier Co-op" })).toContainText("$18,700.00");

    await page.locator("#chk-memo").fill("Spring inputs settlement");
    const checkWritePromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/tenants/callahan-farm/books/op/books.checks.write") &&
        res.request().method() === "POST",
    );
    const checkPdfPromise = page.waitForResponse(
      (res) =>
        (res.url().includes("/api/tenants/callahan-farm/books/checks/") &&
          res.url().includes("/pdf")) ||
        res.url().includes("/api/tenants/callahan-farm/docs/check"),
    );
    const checkDownloadPromise = page.waitForEvent("download");

    await page.getByTestId("write-print-check-btn").click();

    const checkWriteResp = await checkWritePromise;
    expect(checkWriteResp.status()).toBe(200);

    const checkPdfResp = await checkPdfPromise;
    expect(checkPdfResp.status()).toBe(200);
    expect(checkPdfResp.headers()["content-type"]).toContain("application/pdf");
    const pdfBytes = await checkPdfResp.body();
    expect(pdfBytes.subarray(0, 5).toString("ascii")).toBe("%PDF-");

    const checkDownload = await checkDownloadPromise;
    expect(checkDownload.suggestedFilename().toLowerCase()).toContain(".pdf");

    const check = page.getByRole("row").filter({ has: page.getByRole("cell", { name: "1055", exact: true }) });
    await expect(check).toContainText("Frontier Co-op");
    await expect(check).toContainText("$18,700.00");
    await expect(check).toContainText("Queued to print");
    const printReview = page.getByTestId("check-print-confirm");
    await expect(printReview).toContainText("#1055");
    await printReview.getByRole("button", { name: "Confirm printed" }).click();
    await expect(printReview).toBeHidden();
    await expect(check).toContainText("Printed");

    const booksShot = await captureVisualProof(page, "01-callahan-farm", "books");
    expect(fs.statSync(booksShot).size).toBeGreaterThan(5_000);

    await books.getByRole("button", { name: "Equipment, Loans & Tax" }).click();
    await page.getByRole("tab", { name: "Loans" }).click();
    await page.getByTestId("register-loan-btn").click();
    const loanDrawer = page.getByTestId("register-loan-drawer");
    await expect(loanDrawer).toBeVisible();
    await loanDrawer.locator("#ln-kind").selectOption("operating_loc");
    await loanDrawer.locator("#ln-lender").fill("Farm Credit Services of America");
    await loanDrawer.locator("#ln-gl").selectOption("2510");
    await loanDrawer.locator("#ln-principal").fill("0.00");
    await loanDrawer.locator("#ln-limit").fill("250000.00");
    await loanDrawer.locator("#ln-apr").fill("7.50");
    await loanDrawer.locator("#ln-orig").fill("2026-01-15");
    await loanDrawer.locator("#ln-mat").fill("2027-01-15");

    const regLoanResp = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.loans.register") && res.request().method() === "POST",
    );
    await loanDrawer.getByTestId("submit-register-loan-btn").click();
    expect((await regLoanResp).status()).toBe(200);
    await expect(page.getByRole("main")).toContainText("Farm Credit Services of America");

    await page.getByRole("tab", { name: "Fuel tax credit" }).click();
    await expect(page.getByTestId("form-4136-fuel-card")).toBeVisible();

    await page.getByTestId("record-fuel-btn").click();
    const fuelDrawer = page.getByTestId("record-fuel-drawer");
    await expect(fuelDrawer).toBeVisible();
    await fuelDrawer.locator("#fuel-date").fill("2026-05-15");
    await fuelDrawer.locator("#fuel-vendor").fill("Custer County Co-op Bulk Fuel");
    await fuelDrawer.locator("#fuel-kind").selectOption("undyed_off_road_diesel");
    await fuelDrawer.locator("#fuel-gal").fill("1200");
    await fuelDrawer.locator("#fuel-cost").fill("4140.00");
    await fuelDrawer.locator("#fuel-ent").fill("CORN-2026");

    const fuelResp = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.fuel.record") && res.request().method() === "POST",
    );
    await fuelDrawer.getByRole("button", { name: /Record Fuel Purchase/i }).click();
    expect((await fuelResp).status()).toBe(200);
    await expect(page.getByTestId("form-4136-fuel-card")).toContainText("$291.60");

    await expect(page.getByRole("tab", { name: "Sales tax" })).toHaveCount(0);
    await page.getByRole("button", { name: "Open Command Palette" }).click();
    const palette = page.getByRole("dialog", { name: "Command Palette" });
    await palette.getByRole("textbox").fill("Show all business tools");
    await palette.getByRole("button", { name: /Show all business tools/ }).click();
    await page.getByRole("tab", { name: "Sales tax" }).click();
    const stateSelect = page.getByTestId("tax-state-select");
    await stateSelect.selectOption("NE");
    await expect(stateSelect).toHaveValue("NE");
    await expect(page.getByRole("main")).toContainText("Rate in Nebraska");

    const nexusResp = page.waitForResponse(
      (res) => res.url().includes("/integrations/nexus") && res.request().method() === "POST",
    );
    await page.getByRole("button", { name: "Check economic nexus" }).click();
    expect((await nexusResp).status()).toBe(200);
    await expect(page.getByRole("main")).toContainText("Under the nexus line in every state");

    await page.getByRole("tab", { name: "Payroll" }).click();
    await page.getByTestId("payroll-import-btn").click();
    await expect(page.locator("#pr-form")).toHaveValue("943");
    await page.locator("#pr-batch-id").fill("PAY-943-2026-HARVEST");
    await page.locator("#pr-provider").fill("Gusto Ag Payroll");
    await page.locator("#pr-cost-center").fill("HARVEST-CREW");
    await page.locator("#pr-start").fill("2026-10-01");
    await page.locator("#pr-end").fill("2026-10-31");
    await page.locator("#pr-post-date").fill("2026-10-31");
    await page.locator("#pr-gross").fill("6400.00");
    await page.locator("#pr-withholdings").fill("960.00");
    await page.locator("#pr-2230").fill("489.60");

    const payrollRespPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.payroll.import") && res.request().method() === "POST",
    );
    await page.getByRole("button", { name: "Post payroll" }).click();
    const payrollResp = await payrollRespPromise;
    expect(payrollResp.status()).toBe(200);
    const payrollReqJson = payrollResp.request().postDataJSON() as Record<string, unknown>;
    expect(payrollReqJson.payroll_form).toBe("943");
    expect(payrollReqJson.is_agricultural_form_943).toBe(true);

    const pfSummary = await server.apiFetch<Record<string, unknown>>(
      "/tenants/callahan-farm/finance/payroll-filing-summary?year=2026&company=CCGC",
    );
    const form943 = pfSummary.form_943 as Record<string, unknown>;
    expect(form943.batch_count).toBe(1);

    await books.getByRole("button", { name: "Checkbook & Bank" }).click();
    await page.getByRole("tab", { name: "Bank feed" }).click();

    await page.getByTestId("banking-account-select").selectOption("1100");
    const stmtInput = page.locator('input[type="file"][accept=".ofx,.qfx,.qbo,.csv,.jsonl,.json"]');

    const chkStmtPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.statements.import") &&
        res.request().method() === "POST",
    );
    await stmtInput.setInputFiles({
      name: "Pinnacle_Checking_2026_04.csv",
      mimeType: "text/csv",
      buffer: Buffer.from(
        "Date,Description,Amount\n2026-04-18,CHECK 1055 FRONTIER CO-OP,-18700.00\n",
        "utf8",
      ),
    });
    const chkStmtResp = await chkStmtPromise;
    expect(chkStmtResp.status()).toBe(200);
    const chkStmtBody = chkStmtResp.request().postDataJSON() as Record<string, unknown>;
    expect(chkStmtBody.source_label).toBe("Pinnacle_Checking_2026_04.csv");
    expect(chkStmtBody.account_code).toBe("1100");
    await expect(page.getByRole("main")).toContainText("CHECK 1055 FRONTIER CO-OP");

    await page.getByTestId("banking-account-select").selectOption("2510");
    await expect(page.getByRole("main")).toContainText("Statement Feed — 2510");

    const locStmtPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/books/op/books.statements.import") &&
        res.request().method() === "POST",
    );
    await stmtInput.setInputFiles({
      name: "FCSA_LOC_2026_04.csv",
      mimeType: "text/csv",
      buffer: Buffer.from(
        "Date,Description,Amount\n2026-04-01,FCSA OPERATING LOC SPRING DRAW,45000.00\n",
        "utf8",
      ),
    });
    const locStmtResp = await locStmtPromise;
    expect(locStmtResp.status()).toBe(200);
    const locStmtBody = locStmtResp.request().postDataJSON() as Record<string, unknown>;
    expect(locStmtBody.source_label).toBe("FCSA_LOC_2026_04.csv");
    expect(locStmtBody.account_code).toBe("2510");
    await expect(page.getByRole("main")).toContainText("FCSA OPERATING LOC SPRING DRAW");

    const cashStmtPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/tenants/callahan-farm/finance/statements") &&
        res.url().includes("basis=cash") && res.url().includes("to=2026-12-31"),
    );
    await books.getByRole("button", { name: /Reports & CPA/i }).click();
    await expect(page.getByTestId("hana-finance-tab")).toHaveCount(0);
    await expect(page.getByRole("tab", { name: "Schedule F", selected: true })).toBeVisible();
    await expect(page.getByRole("heading", { name: /Schedule F/ })).toContainText("Form 1040");
    await page.getByRole("group", { name: "Tax year" }).getByRole("button", { name: "2026" }).click();
    expect((await cashStmtPromise).status()).toBe(200);
    const taxes = page.getByRole("row", { name: /^29 Taxes/ });
    await expect(taxes).toContainText("Employer Payroll Taxes");
    await expect(taxes).toContainText("$489.60");
    await expect(taxes).not.toContainText("Bank Charges");
    const fees = page.getByRole("row", { name: /^32 Other farm expenses/ });
    await expect(fees).toContainText("Bank Charges");
    await expect(fees).toContainText("$35.00");

    await page.getByRole("tab", { name: "Profit & Loss" }).click();
    const pnl = page.getByTestId("pnl-statement");
    for (const [basis, net] of [["Accrual", "-$22,536.75"], ["Cash", "$27,963.25"]]) {
      await page.getByRole("button", { name: basis, exact: true }).click();
      await expect(pnl).toContainText("Amount (" + basis + ")");
      await expect(page.getByTestId("pnl-net-income")).toContainText(net);
      await expect(pnl.getByRole("row", { name: /^4010 Grain Sales/ })).toContainText("$60,500.00");
      await expect(pnl.getByRole("row", { name: /^6110 Chemicals/ })).toBeVisible();
      await expect(pnl.getByRole("row", { name: /^6290 Bank Charges/ })).toContainText("$35.00");
      await expect(pnl.getByRole("row", { name: /Employer Payroll Taxes/ })).toContainText("$489.60");
      await page.getByRole("group", { name: "Accounting basis" }).evaluate(async (group) => {
        await Promise.all(group.getAnimations({ subtree: true }).map(animation => animation.finished));
      });
      const shot = await captureVisualProof(page, "01-callahan-farm", basis === "Cash" ? "reports" : "accrual");
      expect(fs.statSync(shot).size).toBeGreaterThan(5_000);
    }

    const cpaZipPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/tenants/callahan-farm/exports/accountant/download") &&
        res.url().includes("profile=ag_farm"),
    );
    const cpaDownloadPromise = page.waitForEvent("download");
    await page.getByRole("button", { name: "Download CPA package" }).click();

    const cpaZipResp = await cpaZipPromise;
    expect(cpaZipResp.status()).toBe(200);
    expect(cpaZipResp.headers()["content-type"]).toContain("application/zip");
    const zipBytes = await cpaZipResp.body();
    expect(zipBytes.subarray(0, 2).toString("ascii")).toBe("PK");
    expect(zipBytes.length).toBeGreaterThan(1_000);

    const cpaDownload = await cpaDownloadPromise;
    expect(cpaDownload.suggestedFilename().toLowerCase()).toContain(".zip");
    const zipFile = test.info().outputPath("callahan.zip");
    await cpaDownload.saveAs(zipFile);
    expect(fs.readFileSync(zipFile).equals(zipBytes)).toBe(true);

    await auditor.assertClean(page);
  });
});
