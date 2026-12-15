/**
 * Wave 3B Live-Server Playwright E2E — Customer 5: Gabe Petrosian
 * **Ridgeway Precision Machining LLC (`ridgeway-cnc` / `RWPM`, `cnc_job_shop`)**
 *
 * Exercises live Haas `.nc` + `17-4PH` DFM, Qty-Break CPQ Quote + Award to SO/WO,
 * 6061-T6 bar stock receipt & remnant saw cut (honest MTR badge & stock buckets),
 * MES Setup/Run/Unattended Spindle + Scrap+Remake, Rev C ECO lifecycle,
 * and Fail-Closed Quality CoC (`422 COC_EVIDENCE_MISSING` -> gauge + plan + inspection -> `PASS · Verified` PDF)!
 *
 * ZERO `page.route` API mocking — every single call hits the real compiled `bomcad serve` binary!
 */

import { expect, test } from "@playwright/test";
import {
  attachLiveAuditor,
  captureVisualProof,
  startLiveBomcadServer,
  type LiveBomcadServer,
} from "./helpers/liveServer";

test.use({ video: "off" });

const RIDGEWAY_HAAS_NC = `%
O0204 (ACT-HSG-204 REV B - RIDGEWAY HAAS VF-2SS)
G90 G94 G17 G20
T1 M06 (1/2 IN 3FL CARBIDE ENDMILL)
S10000 M03
G54 G00 X0. Y0. Z1.0
G01 Z-0.75 F60.0
G01 X3.0 Y2.0 F85.0
T2 M06 (1.500 PRECISION BORING BAR)
S4200 M03
G01 Z-1.25 F18.0
M30
%
`;

test.describe("Live E2E 05 — Gabe Petrosian / Ridgeway Precision Machining CNC Job Shop", () => {
  let server: LiveBomcadServer;

  test.beforeAll(async () => {
    server = await startLiveBomcadServer();
  });

  test.afterAll(async () => {
    await server?.stop();
  });

  test("runs CNC DFM/G-code, CPQ Quote & Award, Bar Remnants, MES Clocking, Rev C ECO, and CoC Gate", async ({
    page,
  }) => {
    const tenant = "ridgeway-cnc";
    await server.createTenant({
      slug: tenant,
      legal_name: "Ridgeway Precision Machining LLC",
      company_code: "RWPM",
      business_profile: "cnc_job_shop",
      currency: "USD",
    });

    // Seed Plant, Customer, Anodize Subcontractor, Haas VF-2SS Work Center, Item & Routing via live API
    await server.apiFetch(`/tenants/${tenant}/master/plants`, {
      method: "POST",
      body: {
        plant_id: "SHOP-1",
        company: "RWPM",
        name: "Ridgeway CNC Machine Shop",
        address: {
          street: "420 Precision Way",
          city: "Wichita",
          state: "KS",
          postal_code: "67213",
          country_iso2: "US",
        },
        country_iso2: "US",
        timezone: "America/Chicago",
        calendar_code: "STD",
      },
    });

    await server.apiFetch(`/tenants/${tenant}/master/customers`, {
      method: "POST",
      body: {
        id: "CUST-HELIOS",
        company: "RWPM",
        code: "HELIOS",
        name: "Helios Robotics Inc.",
        email: "rfq@helios.example",
        sms_opt_in: false,
        billing_address: {
          street: "700 Innovation Pkwy",
          city: "Boulder",
          state: "CO",
          postal_code: "80301",
          country_iso2: "US",
        },
        payment_terms_days: 30,
        credit_limit: "150000.00",
        tax_exempt: true,
        exemption_cert_no: "CO-RESALE-88",
        properties: [],
      },
    });

    await server.apiFetch(`/tenants/${tenant}/master/vendors`, {
      method: "POST",
      body: {
        id: "V-ANODIZE",
        company: "RWPM",
        code: "MIDWEST-ANO",
        name: "Midwest Anodize & Plating LLC",
        currency: "USD",
        payment_terms_days: 30,
        track_1099: false,
        form_1099_type: "none",
        default_expense_account: "5020",
        is_subcontractor: true,
      },
    });

    await server.apiFetch(`/tenants/${tenant}/master/work-centers`, {
      method: "POST",
      body: {
        id: "WC-VF2SS",
        company: "RWPM",
        plant_id: "SHOP-1",
        code: "VF2SS",
        name: "Haas VF-2SS 3-Axis VMC",
        daily_capacity_minutes: 480,
        shifts_per_day: 1,
        machine_count: 1,
        labor_rate_per_hr: "75.00",
        setup_rate_per_hr: "95.00",
        machine_overhead_rate_per_hr: "115.00",
        equipment_ids: ["HAAS-VF2SS-01"],
      },
    });

    await server.apiFetch(`/tenants/${tenant}/master/items`, {
      method: "POST",
      body: {
        id: "ACT-HSG-204",
        company: "RWPM",
        sku: "ACT-HSG-204",
        name: "Actuator Bearing Housing",
        description: "6061-T6 precision bearing bore +/-0.0005 in, Type III black anodize",
        kind: "manufactured",
        base_unit: "ea",
        uom_conversions: [],
        standard_unit_cost_6dp: "58.000000",
        default_sell_price: "115.00",
        cad_part_id: "ACT-HSG-204",
        plant_mrp: {},
      },
    });

    await server.apiFetch(`/tenants/${tenant}/master/routings`, {
      method: "POST",
      body: {
        id: "RT-ACT-HSG-204",
        company: "RWPM",
        plant_id: "SHOP-1",
        item_id: "ACT-HSG-204",
        revision: "B",
        ops: [
          {
            op_seq: 10,
            name: "CNC Mill & Bore on Haas VF-2SS",
            work_center_id: "WC-VF2SS",
            setup_minutes: "60",
            run_minutes_per_unit: "12",
            is_outside_process: false,
          },
          {
            op_seq: 20,
            name: "MIL-A-8625 Type III Hard Black Anodize",
            work_center_id: "WC-VF2SS",
            setup_minutes: "0",
            run_minutes_per_unit: "0",
            is_outside_process: true,
            subcontract_vendor_id: "V-ANODIZE",
            outside_min_lot_charge: "175.00",
            outside_per_unit_charge: "7.50",
          },
        ],
      },
    });

    const auditor = attachLiveAuditor(page, {
      allowHttpStatuses: [
        { urlPattern: /\/hana\/coverage$/, status: 404 },
        { urlPattern: /\/ops\/work-orders\/[^/]+\/coc\.pdf/, status: 422 },
      ],
    });

    // =========================================================================
    // 1. CncGcodeView — Haas `.nc` Analysis + `17-4PH` Aerospace Alloy DFM
    // =========================================================================
    await server.authenticatePage(page, `#tenants/${tenant}/engineering/cnc`);
    await expect(page.getByRole("heading", { name: /CNC & G-Code Analysis/i })).toBeVisible();

    await page.getByRole("textbox", { name: "G-code source program" }).fill(RIDGEWAY_HAAS_NC);
    const [ncRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/cad/nc-analyze`) && res.request().method() === "POST",
      ),
      page.getByRole("button", { name: /Analyze Program/i }).click(),
    ]);
    expect(ncRes.status()).toBe(200);
    await expect(page.getByText("T01").first()).toBeVisible();
    await expect(page.getByText("T02").first()).toBeVisible();
    await expect(page.getByRole("cell", { name: /1\/2 IN 3FL CARBIDE ENDMILL/i })).toBeVisible();

    const [dfmRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/cad/cnc-analyze`) && res.request().method() === "POST",
      ),
      page.getByTestId("analyze-step-dfm-btn").click(),
    ]);
    expect(dfmRes.status()).toBe(200);
    const dfmCard = page.getByTestId("cnc-dfm-result-card");
    await expect(dfmCard).toBeVisible();
    await expect(dfmCard.getByText(/17-4PH/i)).toBeVisible();

    // =========================================================================
    // 2. SalesCpqView — Evaluate Qty-Break Quote + Save + Award to SO/WO
    // =========================================================================
    await page.getByRole("tab", { name: "Operations" }).click();
    await page.getByRole("button", { name: /Sales & CPQ|Quotes & Sales/i }).click();
    await expect(page.getByRole("heading", { name: /Sales|CPQ|Quotes/i }).first()).toBeVisible();

    await page.getByTestId("sales-tab-quotes").click();
    await page.getByTestId("new-quote-btn").click();
    await page.locator("#cpq-quote-no").fill("QT-2026-0088");
    await page.locator("#cpq-customer").fill("Helios Robotics Inc.");
    await page.locator("#cpq-part").fill("ACT-HSG-204");
    await page.locator("#cpq-breaks").fill("1, 10, 50, 250");

    const [qmRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/sales/quote-matrix`) && res.request().method() === "POST",
      ),
      page.getByTestId("evaluate-quote-matrix-btn").click(),
    ]);
    expect(qmRes.status()).toBe(200);
    await expect(page.getByText("Live Server Matrix")).toBeVisible();

    const [saveQRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/sales/quotes`) && res.request().method() === "POST",
      ),
      page.getByTestId("save-quote-btn").click(),
    ]);
    expect(saveQRes.status()).toBe(201);

    const quoteRow = page.locator("tr", { hasText: "QT-2026-0088" });
    await expect(quoteRow).toBeVisible();
    await quoteRow.getByRole("button", { name: /^Award$/i }).click();

    const awardDrawer = page.getByTestId("award-quote-drawer");
    await expect(awardDrawer).toBeVisible();
    await awardDrawer.locator("#award-qty").selectOption("50");
    await awardDrawer.locator("#award-po").fill("PO-HR-9042");
    await awardDrawer.locator("#award-deposit").fill("50");

    const [awardRes] = await Promise.all([
      page.waitForResponse(
        (res) =>
          res.url().includes(`/tenants/${tenant}/sales/quotes/QT-2026-0088/award`) &&
          res.request().method() === "POST",
      ),
      awardDrawer.getByRole("button", { name: /Award & Create SO \+ WO/i }).click(),
    ]);
    expect(awardRes.status()).toBe(201);
    const awardJson = (await awardRes.json()) as {
      ok: boolean;
      data: {
        sales_order?: { id?: string };
        work_order?: { id?: string; item_id?: string; revision?: string };
        work_order_id?: string;
      };
    };
    const woId = awardJson.data.work_order?.id ?? awardJson.data.work_order_id ?? "";
    expect(woId, "Awarding quote must return created Work Order ID").toBeTruthy();
    const woPartId = awardJson.data.work_order?.item_id ?? "ACT-HSG-204";
    const woFromRev = awardJson.data.work_order?.revision ?? "A";
    await expect(awardDrawer).toBeHidden();
    await expect(page.getByText("PO-HR-9042")).toBeVisible();

    // =========================================================================
    // 3. InventoryRemnantsView — Receive 6061-T6 Bar Stock + Honest MTR + Cut
    // =========================================================================
    await page.getByRole("button", { name: /Inventory|Bar Stock|Remnants/i }).click();
    await expect(page.getByRole("heading", { name: /Inventory Buckets & 6-dp Bar Remnants/i })).toBeVisible();

    await page.getByTestId("receive-bar-stock-btn").click();
    const rcvDrawer = page.getByTestId("receive-bar-stock-drawer");
    await expect(rcvDrawer).toBeVisible();
    await rcvDrawer.locator("#rcv-rem-id").fill("REM-6061-01");
    await rcvDrawer.locator("#rcv-part-id").fill("BAR-6061-2.5X4");
    await rcvDrawer.locator("#rcv-alloy").fill("6061-T6511 Aluminum");
    await rcvDrawer.locator("#rcv-shape").selectOption("rectangle");
    await rcvDrawer.locator("#rcv-dim1").fill("4.0");
    await rcvDrawer.locator("#rcv-dim2").fill("2.5");
    await rcvDrawer.locator("#rcv-len").fill("144.000000");
    await rcvDrawer.locator("#rcv-bar-price").fill("264.00");

    const [rcvRes] = await Promise.all([
      page.waitForResponse(
        (res) =>
          res.url().includes(`/tenants/${tenant}/ledger/remnants/receive`) &&
          res.request().method() === "POST",
      ),
      rcvDrawer.getByRole("button", { name: /Receive Bar Stock/i }).click(),
    ]);
    expect(rcvRes.status()).toBe(201);
    await expect(rcvDrawer).toBeHidden();

    // Verify honest `Missing MTR` badge on REM-6061-01 AND real stock position bucket
    const remRow = page.locator("tr", { hasText: "REM-6061-01" });
    await expect(remRow).toBeVisible();
    await expect(remRow.getByText("Missing MTR")).toBeVisible();
    await expect(remRow.getByText("144.000000")).toBeVisible();
    const stockRow = page.locator("tr", { hasText: "BAR-6061-2.5X4" }).first();
    await expect(stockRow).toBeVisible();
    await expect(stockRow.getByText("Unrestricted")).toBeVisible();

    // Cut 5 blanks × 4.375 in (+ 0.125 in kerf = 22.5 in consumed -> 121.500000 in left)
    await page.getByRole("textbox", { name: "Work Order ID for saw cut" }).fill(woId);
    await page.getByRole("spinbutton", { name: "Blank count" }).fill("5");
    await page.getByRole("textbox", { name: "Cut length inches" }).fill("4.375000");
    await page.getByRole("textbox", { name: "Saw kerf override inches" }).fill("0.125000");

    const [cutRes] = await Promise.all([
      page.waitForResponse(
        (res) =>
          res.url().includes(`/tenants/${tenant}/ledger/remnants/cut`) &&
          res.request().method() === "POST",
      ),
      remRow.getByRole("button", { name: /Cut 4\.375/i }).click(),
    ]);
    expect(cutRes.status()).toBe(201);
    await expect(remRow.getByText("121.500000")).toBeVisible();

    // =========================================================================
    // 4. ShopFloorMesView — Setup / Run / Unattended Spindle + Scrap+Remake
    // =========================================================================
    await page.getByRole("button", { name: /Shop Floor \(MES\)/i }).click();
    await expect(page.getByRole("heading", { name: /Shop Floor Execution \(MES\)/i })).toBeVisible();

    const woCard = page.locator(".card", { hasText: woId }).first();
    await expect(woCard).toBeVisible();

    // Clock Setup -> Run -> Unattended Spindle -> Scrap + Remake
    const [setupRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/mes/clock`) && res.request().method() === "POST",
      ),
      woCard.getByRole("button", { name: /^Setup$/ }).click(),
    ]);
    expect(setupRes.status()).toBe(201);

    const [runRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/mes/clock`) && res.request().method() === "POST",
      ),
      woCard.getByRole("button", { name: /^Run$/ }).click(),
    ]);
    expect(runRes.status()).toBe(201);

    const [unattRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/mes/clock`) && res.request().method() === "POST",
      ),
      woCard.getByRole("button", { name: /Unattended Spindle/i }).click(),
    ]);
    expect(unattRes.status()).toBe(201);
    await expect(woCard.getByText("Unattended").first()).toBeVisible();

    const [scrapRes] = await Promise.all([
      page.waitForResponse(
        (res) =>
          res.url().includes(`/tenants/${tenant}/ops/scrap-remake`) &&
          res.request().method() === "POST",
      ),
      woCard.getByRole("button", { name: /Scrap \+ Remake/i }).click(),
    ]);
    expect(scrapRes.status()).toBe(201);
    await expect(page.getByTestId("mes-job-costing-card")).toBeVisible();

    // Capture crisp Shop Floor MES screenshot!
    const shopShot = await captureVisualProof(page, "05-ridgeway-cnc", "shopfloor");
    expect(shopShot).toContain("05-ridgeway-cnc-shopfloor.png");

    // =========================================================================
    // 5. ChangesEcoView — Create, Approve & Implement Rev C ECO
    // =========================================================================
    await page.getByRole("tab", { name: "Engineering" }).click();
    await page.getByRole("button", { name: /Changes & ECO/i }).click();
    await expect(page.getByTestId("persisted-ecos-card")).toBeVisible();

    await page.getByTestId("new-eco-btn").click();
    const ecoDrawer = page.getByTestId("create-eco-drawer");
    await expect(ecoDrawer).toBeVisible();
    await ecoDrawer.locator("label", { hasText: "ECO ID" }).locator("input").fill("ECO-RWPM-2026-C");
    await ecoDrawer.locator("label", { hasText: "Part ID" }).locator("input").fill(woPartId);
    await ecoDrawer.locator("label", { hasText: "From Revision" }).locator("input").fill(woFromRev);
    await ecoDrawer.locator("label", { hasText: "To Revision" }).locator("input").fill("C");
    await ecoDrawer
      .locator("label", { hasText: "Title" })
      .locator("input")
      .fill("Relieve outer housing diameter by 2 mm");

    const [createEcoRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/ecm/ecos`) && res.request().method() === "POST",
      ),
      ecoDrawer.getByRole("button", { name: /^Create ECO$/i }).click(),
    ]);
    expect(createEcoRes.status()).toBe(201);
    await expect(ecoDrawer).toBeHidden();

    const ecoRow = page.getByTestId("eco-row-ECO-RWPM-2026-C");
    await expect(ecoRow).toBeVisible();

    const [approveEcoRes] = await Promise.all([
      page.waitForResponse(
        (res) =>
          res.url().includes(`/tenants/${tenant}/ecm/ecos/ECO-RWPM-2026-C/approve`) &&
          res.request().method() === "POST",
      ),
      ecoRow.getByRole("button", { name: /^Approve$/i }).click(),
    ]);
    expect(approveEcoRes.status()).toBe(200);

    const [implEcoRes] = await Promise.all([
      page.waitForResponse(
        (res) =>
          res.url().includes(`/tenants/${tenant}/ecm/ecos/ECO-RWPM-2026-C/implement`) &&
          res.request().method() === "POST",
      ),
      ecoRow.getByRole("button", { name: /^Implement$/i }).click(),
    ]);
    expect(implEcoRes.status()).toBe(200);
    const implCard = page.getByTestId("eco-implement-result-card");
    await expect(implCard).toBeVisible();
    await expect(implCard.getByText(/Item Rev Bumped → C/i)).toBeVisible();

    // =========================================================================
    // 6. QualityCertsView — 422 COC_EVIDENCE_MISSING -> Gauge + Plan + Insp -> PASS PDF
    // =========================================================================
    await page.getByRole("tab", { name: "Operations" }).click();
    await page.getByRole("button", { name: /Quality & Certs/i }).click();
    await expect(page.getByRole("heading", { name: /Quality, Fail-Closed CoC & Cert Packets/i })).toBeVisible();

    const certRow = page.locator("tr", { hasText: woId }).first();
    await expect(certRow).toBeVisible();
    await expect(certRow.getByTestId("coc-evidence-missing-badge")).toBeVisible();

    // Trigger honest 422 COC_EVIDENCE_MISSING before physical inspection
    const [coc422Res] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/ops/work-orders/${woId}/coc.pdf`) && res.request().method() === "GET",
      ),
      certRow.getByRole("button", { name: /^CoC$/i }).click(),
    ]);
    expect(coc422Res.status()).toBe(422);
    await expect(page.getByText(/COC_EVIDENCE_MISSING/i).first()).toBeVisible();
    await expect(page.getByText("Honest Fail-Closed Compliance Guard Active")).toBeVisible();

    // Register calibrated gauge (`GAUGE-MIT-BORE-01`)
    await page.getByTestId("register-gauge-btn").click();
    const gaugeDrawer = page.getByTestId("quality-gauge-drawer");
    await expect(gaugeDrawer).toBeVisible();
    await gaugeDrawer.locator("#gauge-id").fill("GAUGE-MIT-BORE-01");
    await gaugeDrawer.locator("#gauge-name").fill("Mitutoyo Holtest 3-Point Bore Micrometer");
    await gaugeDrawer.locator("#gauge-serial").fill("MIT-55412");
    await gaugeDrawer.locator("#gauge-cal-on").fill("2026-01-15");
    await gaugeDrawer.locator("#gauge-cal-due").fill("2027-01-15");
    const [gaugeRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/quality/gauges`) && res.request().method() === "POST",
      ),
      gaugeDrawer.getByRole("button", { name: /Register Gauge/i }).click(),
    ]);
    expect(gaugeRes.status()).toBe(201);
    await expect(gaugeDrawer).toBeHidden();
    await expect(page.getByText("GAUGE-MIT-BORE-01", { exact: true }).first()).toBeVisible();

    // Create Inspection Plan (`IP-ACT-HSG-204-C`)
    await page.getByTestId("create-plan-btn").click();
    const planDrawer = page.getByTestId("quality-plan-drawer");
    await expect(planDrawer).toBeVisible();
    await planDrawer.locator("#plan-id").fill("IP-ACT-HSG-204-C");
    await planDrawer.locator("#plan-part").fill(woPartId);
    await planDrawer.locator("#plan-rev").fill("C");
    const [planRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/quality/plans`) && res.request().method() === "POST",
      ),
      planDrawer.getByRole("button", { name: /Create Inspection Plan/i }).click(),
    ]);
    expect(planRes.status()).toBe(201);
    await expect(planDrawer).toBeHidden();
    await expect(page.getByRole("cell", { name: "IP-ACT-HSG-204-C" })).toBeVisible();

    // Log Passing Physical Inspection (`POST /quality/inspections`)
    await certRow.getByRole("button", { name: /Log Meas\./i }).click();
    const inspDrawer = page.getByTestId("quality-inspection-drawer");
    await expect(inspDrawer).toBeVisible();
    await inspDrawer.locator("#insp-plan").selectOption("IP-ACT-HSG-204-C");
    const [inspRes] = await Promise.all([
      page.waitForResponse(
        (res) =>
          res.url().includes(`/tenants/${tenant}/quality/inspections`) &&
          res.request().method() === "POST",
      ),
      inspDrawer.getByRole("button", { name: /Record Physical Inspection/i }).click(),
    ]);
    expect(inspRes.status()).toBe(201);
    await expect(inspDrawer).toBeHidden();

    // Verify CoC flips to PASS · Verified AND PDF downloads with real %PDF- bytes!
    await expect(certRow.getByTestId("coc-pass-verified-badge")).toBeVisible();
    const [cocOkRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/ops/work-orders/${woId}/coc.pdf`) && res.request().method() === "GET",
      ),
      certRow.getByRole("button", { name: /^CoC$/i }).click(),
    ]);
    expect(cocOkRes.status()).toBe(200);
    expect(cocOkRes.headers()["content-type"]).toContain("application/pdf");
    const pdfBuf = await cocOkRes.body();
    expect(pdfBuf.subarray(0, 5).toString("ascii")).toBe("%PDF-");

    // Capture crisp Quality CoC screenshot!
    const qualShot = await captureVisualProof(page, "05-ridgeway-cnc", "quality");
    expect(qualShot).toContain("05-ridgeway-cnc-quality.png");

    await auditor.assertClean(page);
  });
});
