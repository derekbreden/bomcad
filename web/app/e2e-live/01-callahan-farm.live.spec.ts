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

test.use({ video: "off" });

test.describe("Live Server E2E — Customer 1: Callahan Creek Grain & Cattle LLC (ag_farm)", () => {
  test.describe.configure({ timeout: 120_000 });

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

  test("full live ag_farm workflow: profile UI, QB dry-run->commit, bill+voucher check PDF, 1100/2510 banking, NE/943/4136, Cash vs Accrual P&L + Schedule F CPA .zip", async ({
    page,
  }) => {
    const auditor = attachLiveAuditor(page);

    await server.authenticatePage(page, "#callahan-farm/books/overview");

    // Wait for live session & tenant metadata to finish hydrating
    await expect(page.getByTestId("topbar-tenant-pill")).toContainText(
      "Callahan Creek Grain & Cattle LLC",
    );
    await expect(page.getByTestId("topbar-profile-pill")).toContainText("Ag / Schedule F");

    // 1. Verify profile-adapted UI: Sidebar hides CNC & MD04 by default, reveals ONLY via toggle-all-workspaces-btn
    const areaTabs = page.getByRole("tablist", { name: "Bomcad Areas" });
    await areaTabs.getByRole("tab", { name: "Engineering" }).click();
    await expect(page.locator("aside.sidebar").getByRole("button", { name: /CNC/i })).toHaveCount(0);
    await expect(page.getByTestId("toggle-all-workspaces-btn")).toBeVisible();

    await areaTabs.getByRole("tab", { name: "Operations" }).click();
    await expect(
      page.locator("aside.sidebar").getByRole("button", { name: /Planning \(MD04/i }),
    ).toHaveCount(0);

    // Toggle "Show all workspaces" -> MD04 and CNC now appear
    await page.getByTestId("toggle-all-workspaces-btn").click();
    await expect(
      page.locator("aside.sidebar").getByRole("button", { name: /Planning \(MD04/i }),
    ).toBeVisible();
    await areaTabs.getByRole("tab", { name: "Engineering" }).click();
    await expect(
      page.locator("aside.sidebar").getByRole("button", { name: /CNC/i }),
    ).toBeVisible();

    // Return to tailored Ag / Schedule F workspaces
    await page.getByTestId("toggle-all-workspaces-btn").click();
    await areaTabs.getByRole("tab", { name: "Operations" }).click();
    await expect(
      page.locator("aside.sidebar").getByRole("button", { name: /Planning \(MD04/i }),
    ).toHaveCount(0);

    // 2. QuickBooks CSV + QBO JSON 2-Step Dry-Run -> Commit in IntegrationsImportView
    await page.locator("aside.sidebar").getByRole("button", { name: /Integrations/i }).click();
    await expect(page.getByRole("heading", { name: /Integrations & Migration Import/i })).toBeVisible();
    // HANA tab must be hidden on non-HANA ag_farm vault
    await expect(page.getByTestId("hana-sandbox-tab")).toHaveCount(0);

    const qbFileInput = page.locator(
      'input[type="file"][accept=".csv,.iif,.zip,.json"]',
    );

    // 2a. Messy QuickBooks Desktop GL CSV Dry-Run -> Commit
    const csvDryRunResp = page.waitForResponse(
      (res) =>
        res.url().includes("/api/v2/tenants/callahan-farm/migrations/quickbooks") &&
        res.request().method() === "POST",
    );
    await qbFileInput.setInputFiles({
      name: "Callahan_GL_2026.csv",
      mimeType: "text/csv",
      buffer: Buffer.from(MESSY_QBD_GL_CSV, "utf8"),
    });
    const csvDryRun = await csvDryRunResp;
    expect(csvDryRun.status()).toBe(200);

    await expect(page.getByTestId("migration-dry-run-panel")).toBeVisible();
    await expect(page.getByTestId("migration-dry-run-panel")).toContainText("Ready to Commit");

    const csvCommitResp = page.waitForResponse(
      (res) =>
        res.url().includes("/api/v2/tenants/callahan-farm/migrations/quickbooks") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("commit-migration-btn").click();
    const csvCommit = await csvCommitResp;
    expect(csvCommit.status()).toBe(200);
    await expect(page.getByTestId("migration-dry-run-panel")).toContainText("Committed");
    await expect(page.getByTestId("migration-import-log")).toContainText(
      /QuickBooks migration committed to live ledger/i,
    );

    // 2b. QuickBooks Online JSON Dry-Run -> Commit
    const qboDryRunResp = page.waitForResponse(
      (res) =>
        res.url().includes("/api/v2/tenants/callahan-farm/migrations/quickbooks") &&
        res.request().method() === "POST",
    );
    await qbFileInput.setInputFiles({
      name: "Callahan_QBO_2026.json",
      mimeType: "application/json",
      buffer: Buffer.from(QBO_JSON_EXPORT, "utf8"),
    });
    const qboDryRun = await qboDryRunResp;
    expect(qboDryRun.status()).toBe(200);
    await expect(page.getByTestId("migration-dry-run-panel")).toContainText("Ready to Commit");

    const qboCommitResp = page.waitForResponse(
      (res) =>
        res.url().includes("/api/v2/tenants/callahan-farm/migrations/quickbooks") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("commit-migration-btn").click();
    const qboCommit = await qboCommitResp;
    expect(qboCommit.status()).toBe(200);
    await expect(page.getByTestId("migration-dry-run-panel")).toContainText("Committed");

    // 3. Enter Vendor Bill + Write & Print Voucher Check (`books.checks.write` -> real %PDF-) in MoneyOutView
    await areaTabs.getByRole("tab", { name: "Books" }).click();
    await page.locator("aside.sidebar").getByRole("button", { name: /Money Out/i }).click();
    await expect(page.getByRole("heading", { name: /Money Out/i })).toBeVisible();

    await page.getByTestId("new-vendor-bill-btn").click();
    const billDrawer = page.getByTestId("new-vendor-bill-drawer");
    await expect(billDrawer).toBeVisible();

    await billDrawer.locator("#vb-id").fill("BILL-FC-2026-01");
    await billDrawer.locator("#vb-ref").fill("FC-INV-8821");
    await billDrawer.locator("#vb-date").fill("2026-04-10");
    await billDrawer.locator("#vb-due").fill("2026-05-10");
    await billDrawer.locator("#vb-vendor-id").fill("V-FRONTIER");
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
        res.url().includes("/api/v2/tenants/callahan-farm/books/op/books.bills.record") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("submit-vendor-bill-btn").click();
    expect((await postBillResp).status()).toBe(200);
    await expect(billDrawer).toBeHidden();
    await expect(page.locator("main.main-pane")).toContainText("BILL-FC-2026-01");
    await expect(page.locator("main.main-pane")).toContainText("$18,700.00");

    // Switch to Checks & Laser PDF subtab, apply check to open bill, write & verify real %PDF- stream!
    await page.getByRole("button", { name: /Checks & Laser PDF/i }).click();
    await page.locator("#chk-num").fill("1055");
    await page.locator("#chk-date").fill("2026-04-18");
    await page.locator("#chk-payee").fill("Frontier Co-op");
    await page.locator("#chk-memo").fill("Spring inputs settlement");

    // Apply check to BILL-FC-2026-01 (C6 unified AP settlement)
    const billCheckboxLabel = page.locator("label", { hasText: "BILL-FC-2026-01" });
    await expect(billCheckboxLabel).toBeVisible();
    await billCheckboxLabel.locator('input[type="checkbox"]').check();
    await expect(page.locator("#chk-amt")).toHaveValue("18700.00");

    const checkWritePromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/v2/tenants/callahan-farm/books/op/books.checks.write") &&
        res.request().method() === "POST",
    );
    const checkPdfPromise = page.waitForResponse(
      (res) =>
        (res.url().includes("/api/v2/tenants/callahan-farm/books/checks/") &&
          res.url().includes("/pdf")) ||
        res.url().includes("/api/v2/tenants/callahan-farm/docs/check"),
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

    await expect(page.locator("main.main-pane")).toContainText("#1055");

    // Capture crisp visual proof screenshot #1: Books / Money Out Check Register
    const booksShot = await captureVisualProof(page, "01-callahan-farm", "books");
    expect(fs.statSync(booksShot).size).toBeGreaterThan(5_000);

    // 4. Assets, Loans (Operating LOC 2510), Form 4136 Fuel, NE Nebraska State, Form 943 Payroll
    await page
      .locator("aside.sidebar")
      .getByRole("button", { name: /Equipment, Livestock, Loans & Tax/i })
      .click();
    await expect(page.getByTestId("form-4136-fuel-card")).toBeVisible();

    // 4a. Register Operating LOC on GL 2510 so Banking Recon tests real 2510 LOC statements
    await page.getByTestId("register-loan-btn").click();
    const loanDrawer = page.getByTestId("register-loan-drawer");
    await expect(loanDrawer).toBeVisible();
    await loanDrawer.locator("#ln-id").fill("LOC-FCSA-2026");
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
    await loanDrawer.getByRole("button", { name: /Register Loan \/ LOC/i }).click();
    expect((await regLoanResp).status()).toBe(200);
    await expect(page.locator("main.main-pane")).toContainText("LOC-FCSA-2026");

    // 4b. Log Off-Road Diesel Fuel Purchase (Form 4136 credit)
    await page.getByTestId("record-fuel-btn").click();
    const fuelDrawer = page.getByTestId("record-fuel-drawer");
    await expect(fuelDrawer).toBeVisible();
    await fuelDrawer.locator("#fuel-id").fill("FUEL-2026-01");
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

    // 4c. Verify NE (Nebraska) is selectable in 50-state tax table + run live nexus evaluation
    const stateSelect = page.getByTestId("tax-state-select");
    await stateSelect.selectOption("NE");
    await expect(stateSelect).toHaveValue("NE");
    await expect(page.locator("main.main-pane")).toContainText(/NE Rate:/);

    const nexusResp = page.waitForResponse(
      (res) => res.url().includes("/integrations/nexus") && res.request().method() === "POST",
    );
    await page.getByRole("button", { name: /Evaluate 50-State Nexus/i }).click();
    expect((await nexusResp).status()).toBe(200);
    await expect(page.locator("main.main-pane")).toContainText(/Evaluated 51 jurisdictions/i);

    // 4d. Form 943 Agricultural Payroll Import (pinned C2)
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
    await page.getByRole("button", { name: /Post Payroll Journal/i }).click();
    const payrollResp = await payrollRespPromise;
    expect(payrollResp.status()).toBe(200);
    const payrollReqJson = payrollResp.request().postDataJSON() as Record<string, unknown>;
    expect(payrollReqJson.payroll_form).toBe("943");
    expect(payrollReqJson.is_agricultural_form_943).toBe(true);

    // Verify GET /finance/payroll-filing-summary reports Form 943 batch
    const pfSummary = await server.apiFetch<Record<string, unknown>>(
      "/tenants/callahan-farm/finance/payroll-filing-summary?year=2026&company=CCGC",
    );
    const form943 = pfSummary.form_943 as Record<string, unknown>;
    expect(form943.batch_count).toBe(1);

    // 5. Banking & Recon: Account switch (`1100` -> `2510` Operating LOC) + CSV statement import (`source_label` C9)
    await page.locator("aside.sidebar").getByRole("button", { name: /Banking & Recon/i }).click();
    await expect(page.getByTestId("banking-account-select")).toBeVisible();

    // 5a. Import Checking (1100) CSV statement with check #1055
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
    await expect(page.locator("main.main-pane")).toContainText("CHECK 1055 FRONTIER CO-OP");

    // 5b. Switch to Operating LOC (2510) and import LOC CSV statement
    await page.getByTestId("banking-account-select").selectOption("2510");
    await expect(page.locator("main.main-pane")).toContainText("Statement Feed — 2510");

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
    await expect(page.locator("main.main-pane")).toContainText("FCSA OPERATING LOC SPRING DRAW");

    // 6. ReportsCpaView: HANA tab hidden, Cash vs Accrual P&L, auto-Schedule-F CPA .zip
    await page.locator("aside.sidebar").getByRole("button", { name: /Reports & CPA/i }).click();
    await expect(page.getByTestId("pnl-statement")).toBeVisible();
    await expect(page.getByTestId("hana-finance-tab")).toHaveCount(0);
    await expect(page.getByTestId("books-close-actions-bar")).toContainText(
      "Schedule F (Form 1040)",
    );

    // Ensure full 2026 window is selected so all Q1-Q4 entries appear regardless of clock date
    await page.getByLabel("Report start date").fill("2026-01-01");
    await page.getByLabel("Report end date").fill("2026-12-31");

    // Verify Accrual P&L shows real Grain Sales & Crop Inputs
    await expect(page.getByTestId("pnl-statement")).toContainText(
      "Income Statement (P&L) — Accrual Basis",
    );
    await expect(page.getByTestId("pnl-statement")).toContainText("4010");
    await expect(page.getByTestId("pnl-statement")).toContainText("6110");
    const accrualNetText = await page.getByTestId("pnl-net-income").innerText();
    expect(accrualNetText).toMatch(/\$[\d,]+\.\d{2}/);

    // Toggle to Cash Basis P&L -> real backend Cash Basis statements!
    const cashStmtPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/v2/tenants/callahan-farm/finance/statements") &&
        res.url().includes("basis=cash"),
    );
    await page.getByTestId("basis-cash-btn").click();
    expect((await cashStmtPromise).status()).toBe(200);
    await expect(page.getByTestId("pnl-statement")).toContainText(
      "Income Statement (P&L) — Cash Basis",
    );
    await expect(page.getByTestId("pnl-statement")).toContainText("4010");

    // Capture crisp visual proof screenshot #2: Schedule F Reports & Cash P&L
    const reportsShot = await captureVisualProof(page, "01-callahan-farm", "reports");
    expect(fs.statSync(reportsShot).size).toBeGreaterThan(5_000);

    // Download auto-Schedule-F CPA .zip and verify real PK zip bytes + profile=ag_farm
    const cpaZipPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/v2/tenants/callahan-farm/exports/accountant/download") &&
        res.url().includes("profile=ag_farm"),
    );
    const cpaDownloadPromise = page.waitForEvent("download");
    await page.getByRole("button", { name: /Download CPA \.zip/i }).click();

    const cpaZipResp = await cpaZipPromise;
    expect(cpaZipResp.status()).toBe(200);
    expect(cpaZipResp.headers()["content-type"]).toContain("application/zip");
    const zipBytes = await cpaZipResp.body();
    expect(zipBytes.subarray(0, 2).toString("ascii")).toBe("PK");
    expect(zipBytes.length).toBeGreaterThan(1_000);

    const cpaDownload = await cpaDownloadPromise;
    expect(cpaDownload.suggestedFilename().toLowerCase()).toContain(".zip");

    // Final strict audit: 0 page errors, 0 console errors, 0 unexpected 4xx/5xx, 0 backticks, 0 AI-crutch copy
    await auditor.assertClean(page);
  });
});
