import { fileURLToPath } from "node:url";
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

test.describe("Ridgeway Precision Machining", () => {
  let server: LiveBomcadServer;

  test.beforeAll(async () => {
    // The registered shop owner is the sole member, including when testing on a desktop.
    server = await startLiveBomcadServer({ env: { BOMCAD_AUTH_MODE: "multi_user" } });
  });

  test.afterAll(async () => {
    await server?.stop();
  });

  test("runs CNC analysis, quotes and cuts a job, certifies it and puts it on hold after a revision", async ({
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
        { urlPattern: /\/ecm\/ecos\/ECO-RWPM-2026-[CD]\/signoff$/, status: 403 },
      ],
    });

    await server.authenticatePage(page, `#tenants/${tenant}/engineering/cnc`);
    await expect(page.getByRole("heading", { name: /CNC & G-Code Analysis/i })).toBeVisible();

    await page.getByRole("textbox", { name: "G-code program" }).fill(RIDGEWAY_HAAS_NC);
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

    await page.getByLabel("Upload 3D File").setInputFiles(
      fileURLToPath(new URL("../../../examples/bracket/bracket.step", import.meta.url)),
    );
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

    await page.getByTestId("studio-switcher").click();
    await page.getByTestId("start-quotes").click();
    await expect(page.getByRole("heading", { level: 1, name: "Quotes" })).toBeVisible();
    await page.getByTestId("quote-mode-cnc").click();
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
    await expect(page.getByText("Prices checked")).toBeVisible();

    const [saveQRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/sales/quotes`) && res.request().method() === "POST",
      ),
      page.getByTestId("save-quote-btn").click(),
    ]);
    expect(saveQRes.status()).toBe(201);

    await expect(page.getByTestId("quote-review-QT-2026-0088")).toBeVisible();
    await page.getByTestId("quote-award-QT-2026-0088").click();

    const awardDrawer = page.getByTestId("award-quote-drawer");
    await expect(awardDrawer).toBeVisible();
    await awardDrawer.locator("#award-qty").selectOption("50");
    await awardDrawer.locator("#award-po").fill("PO-HR-9042");
    await awardDrawer.locator("#award-deposit").fill("50");
    await awardDrawer.getByLabel("Also create a work order").check();

    const [awardRes] = await Promise.all([
      page.waitForResponse(
        (res) =>
          res.url().includes(`/tenants/${tenant}/sales/quotes/QT-2026-0088/award`) &&
          res.request().method() === "POST",
      ),
      awardDrawer.getByRole("button", { name: "Create sales and work orders" }).click(),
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
    await expect(page.getByRole("heading", { level: 1, name: "Orders" })).toBeVisible();
    await expect(page.getByText(/PO-HR-9042/).first()).toBeVisible();
    await page.keyboard.press("Escape");

    await page.getByTestId("studio-switcher").click();
    await page.getByTestId("start-inventory").click();
    await page.getByTestId("inv-tab-remnants").click();
    await expect(page.getByRole("heading", { name: "Heat-Tracked Bar Stock Remnants" })).toBeVisible();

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

    const remRow = page.locator("tr", { hasText: "REM-6061-01" });
    await expect(remRow).toBeVisible();
    await expect(remRow.getByText("Missing MTR")).toBeVisible();
    await expect(remRow.getByText("144.000000")).toBeVisible();
    await page.getByRole("tab", { name: "Stock on Shelf" }).click();
    const stockRow = page.getByTestId("shelf-row-BAR-6061-2.5X4");
    await stockRow.click();
    await expect(page.getByTestId("properties-inspector")).toContainText("On the shelf");
    await page.getByRole("button", { name: "Close Properties Inspector" }).click();
    await page.getByRole("tab", { name: "Bar Remnants" }).click();

    // Five 4.375 inch blanks plus a 0.125 inch kerf per cut consume 22.5 inches.
    await page.getByLabel("Work Order ID for saw cut").fill(woId);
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

    await page.getByTestId("studio-switcher").click();
    await page.getByTestId("studio-tickets").click();
    await page.getByTestId("sidebar-ops.mes").click();
    await page.getByRole("tab", { name: "Cards" }).click();
    await expect(page.getByRole("heading", { name: "Work Orders" })).toBeVisible();

    const woCard = page.getByTestId(`wo-card-${woId}`);
    await expect(woCard).toBeVisible();

    const clock = async (button: string, action: string) => {
      const [response] = await Promise.all([
        page.waitForResponse(
          (res) => res.url().endsWith(`/tenants/${tenant}/mes/clock`) && res.request().method() === "POST",
        ),
        woCard.getByRole("button", { name: button, exact: true }).click(),
      ]);
      expect(response.status()).toBe(201);
      expect(response.request().postDataJSON()).toMatchObject({ action, work_order_id: woId });
    };
    await clock("Setup", "start_setup");
    await clock("Run", "start_run");
    await clock("Clock Out", "pause");
    await expect(woCard.getByText("Paused", { exact: true })).toBeVisible();

    const [reloaded] = await Promise.all([
      page.waitForResponse((res) => res.url().includes(`/tenants/${tenant}/mes/executions`)),
      page.reload(),
    ]);
    expect((await reloaded.json()).data.executions).toContainEqual(
      expect.objectContaining({ work_order_id: woId, status: "paused" }),
    );
    await page.getByRole("tab", { name: "Cards" }).click();
    await expect(woCard.getByText("Paused", { exact: true })).toBeVisible();
    await expect(woCard.getByText("$41.25", { exact: true })).toBeVisible();
    await expect(woCard).toContainText("Mat $41.25");
    await captureVisualProof(page, "05-ridgeway-cnc", "paused");

    await clock("Clock In", "resume");
    await expect(woCard.getByText("Running", { exact: true })).toBeVisible();
    await clock("Unattended Spindle", "start_unattended_spindle");
    await expect(woCard.getByText("Unattended", { exact: true })).toBeVisible();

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

    const shopShot = await captureVisualProof(page, "05-ridgeway-cnc", "shopfloor");
    expect(shopShot).toContain("05-ridgeway-cnc-shopfloor.png");

    // Measure and certify the original revision before introducing the change.
    await page.getByTestId("sidebar-ops.quality").click();
    await page.getByTestId("quality-tab-certs").click();

    const certRow = page.locator("tr", { hasText: woId }).first();
    await expect(certRow).toBeVisible();
    await expect(certRow.getByTestId("coc-evidence-missing-badge")).toBeVisible();
    await expect(certRow.getByTestId(`wo-cert-packet-btn-${woId}`)).toHaveCount(0);
    await page.getByTestId("quality-tab-plans-gauges").click();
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

    await page.getByTestId("create-plan-btn").click();
    const planDrawer = page.getByTestId("quality-plan-drawer");
    await expect(planDrawer).toBeVisible();
    await planDrawer.locator("#plan-id").fill("IP-Bore");
    await planDrawer.locator("#plan-part").fill(woPartId);
    await planDrawer.locator("#plan-rev").fill(woFromRev);
    await planDrawer.getByRole("button", { name: "Add Characteristic" }).click();
    await planDrawer.getByLabel("Characteristic label").fill("Bore diameter");
    await planDrawer.getByLabel("Nominal mm").fill("25");
    await planDrawer.getByLabel("Plus tolerance mm").fill("0.02");
    await planDrawer.getByLabel("Minus tolerance mm").fill("0.02");
    const [planRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/quality/plans`) && res.request().method() === "POST",
      ),
      planDrawer.getByRole("button", { name: /Create Inspection Plan/i }).click(),
    ]);
    expect(planRes.status()).toBe(201);
    await expect(planDrawer).toBeHidden();
    await expect(page.getByRole("cell", { name: "IP-Bore" })).toBeVisible();

    await page.getByTestId("quality-tab-certs").click();
    await certRow.getByRole("button", { name: "Measure" }).click();
    const inspDrawer = page.getByTestId("quality-inspection-drawer");
    await expect(inspDrawer).toBeVisible();
    await inspDrawer.locator("#insp-plan").selectOption("IP-Bore");
    const record = inspDrawer.getByRole("button", { name: "Record inspection" });
    await expect(record).toBeDisabled();
    await inspDrawer.locator("#insp-date").fill("2026-06-15");
    await inspDrawer.getByLabel("Reading for B1 (mm)").fill("25.01");
    await inspDrawer.getByLabel("Gauge for B1").selectOption("GAUGE-MIT-BORE-01");
    const [inspRes] = await Promise.all([
      page.waitForResponse(
        (res) =>
          res.url().includes(`/tenants/${tenant}/quality/inspections`) &&
          res.request().method() === "POST",
      ),
      record.click(),
    ]);
    expect(inspRes.status()).toBe(201);
    await expect(inspDrawer).toBeHidden();

    await expect(certRow.getByTestId("coc-pass-verified-badge")).toBeVisible();
    await certRow.getByRole("button", { name: `Certification exports for ${woId}` }).click();
    const [cocOkRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/ops/work-orders/${woId}/coc.pdf`) && res.request().method() === "GET",
      ),
      page.getByRole("menuitem", { name: "Download certificate of conformance PDF" }).click(),
    ]);
    expect(cocOkRes.status()).toBe(200);
    expect(cocOkRes.headers()["content-type"]).toContain("application/pdf");
    const pdfBuf = await cocOkRes.body();
    expect(pdfBuf.subarray(0, 5).toString("ascii")).toBe("%PDF-");

    const qualShot = await captureVisualProof(page, "05-ridgeway-cnc", "quality");
    expect(qualShot).toContain("05-ridgeway-cnc-quality.png");

    const review = page.getByTestId("eco-detail-drawer");
    const submitRevision = async (from: string, to: string) => {
      await page.getByTestId("studio-switcher").click();
      await page.getByTestId("studio-bom").click();
      await page.getByTestId("sidebar-eng.eco").click();
      await expect(page.getByTestId("persisted-ecos-card")).toBeVisible();

      await page.getByTestId("new-eco-btn").click();
      const ecoDrawer = page.getByTestId("create-eco-drawer");
      await expect(ecoDrawer).toBeVisible();
      await ecoDrawer.locator("label", { hasText: "ECO ID" }).locator("input").fill(`ECO-RWPM-2026-${to}`);
      await ecoDrawer.locator("label", { hasText: "Part ID" }).locator("input").fill(woPartId);
      await ecoDrawer.locator("label", { hasText: "From Revision" }).locator("input").fill(from);
      await ecoDrawer.locator("label", { hasText: "To Revision" }).locator("input").fill(to);
      await ecoDrawer
        .locator("label", { hasText: "Title" })
        .locator("input")
        .fill("Relieve outer housing diameter by 2 mm");

      await ecoDrawer.getByLabel("Manufacturing Process").selectOption("subtractive_cnc");
      const [createEcoRes] = await Promise.all([
        page.waitForResponse(
          (res) => res.url().includes(`/tenants/${tenant}/ecm/ecos`) && res.request().method() === "POST",
        ),
        ecoDrawer.getByRole("button", { name: /^Create ECO$/i }).click(),
      ]);
      expect(createEcoRes.status(), await createEcoRes.text()).toBe(201);
      await expect(ecoDrawer).toBeHidden();

      const ecoRow = page.getByTestId(`eco-row-ECO-RWPM-2026-${to}`);
      await expect(ecoRow).toBeVisible();

      for (const file of ["cad/bracket.stl", "docs/assembly.pdf"]) {
        await review.getByTestId("eco-upload-revise-file-btn").click();
        await review.getByTestId("eco-inline-upload-file-input").setInputFiles(
          fileURLToPath(new URL(`../../../examples/pump-mount/${file}`, import.meta.url)),
        );
        await expect(review.getByTestId("eco-inline-upload-rev-input")).toHaveValue(to);
        await review.getByTestId("eco-inline-upload-submit-btn").click();
        await expect(review.getByTestId("eco-inline-upload-panel")).toBeHidden();
      }
      await review.getByTestId("eco-detail-submit-btn").click();
      await expect(review.getByText("3 required checks left")).toBeVisible();
      for (const name of [/3D CAD model and drawing/, /BOM redlines/, /Open work orders and purchase orders/]) {
        const item = review.getByRole("checkbox", { name });
        await item.click();
        await expect(item).toBeChecked();
      }
    };
    const signoff = (revision: string) => page.waitForResponse(
      (res) => res.url().endsWith(`/tenants/${tenant}/ecm/ecos/ECO-RWPM-2026-${revision}/signoff`) &&
        res.request().method() === "POST",
    );

    await submitRevision(woFromRev, "C");
    // A sole owner records an explicit override for each review of their own draft.
    for (const stage of ["Engineering Review", "Quality Review", "Manufacturing Release"]) {
      const approve = review.getByRole("button", { name: `Approve ${stage}`, exact: true });
      const [denied] = await Promise.all([signoff("C"), approve.click()]);
      expect(denied.status()).toBe(403);
      const [signed] = await Promise.all([
        signoff("C"),
        review.getByTestId("eco-single-owner-override-btn").click(),
      ]);
      expect(signed.request().postDataJSON()).toMatchObject({ single_owner_override: true, stage_name: stage });
      expect(signed.status(), await signed.text()).toBe(200);
      await expect(approve).toBeHidden();
    }

    await page.getByTestId("eco-detail-implement-btn").click();
    const [implEcoRes] = await Promise.all([
      page.waitForResponse(
        (res) =>
          res.url().includes(`/tenants/${tenant}/ecm/ecos/ECO-RWPM-2026-C/implement`) &&
          res.request().method() === "POST",
      ),
      page.getByTestId("confirm-implement-eco-btn").click(),
    ]);
    expect(implEcoRes.status()).toBe(200);
    const implCard = page.getByTestId("eco-implement-result-card");
    await expect(implCard).toBeVisible();
    await expect(implCard.getByText(/ACT-HSG-204 is now Rev C/i)).toBeVisible();

    // The new revision puts the open order on hold, despite a passing inspection.
    await page.getByTestId("studio-switcher").click();
    await page.getByTestId("studio-tickets").click();
    await page.getByTestId("sidebar-ops.quality").click();
    await page.getByTestId("quality-tab-certs").click();

    await expect(certRow.getByTestId("coc-evidence-missing-badge")).toContainText("is on hold");
    await expect(certRow.getByTestId(`wo-cert-packet-btn-${woId}`)).toHaveCount(0);

    // A teammate joins while the author’s drawer is open. The original member list is stale.
    await submitRevision("C", "D");
    const reviewer = await server.apiFetch<{ user: { user_id: string } }>("/auth/register", {
      method: "POST",
      body: { email: "reviewer@ridgeway.test", display_name: "Priya Sen", password: server.ownerPassword },
    });
    await server.apiFetch(`/tenants/${tenant}/members`, {
      method: "POST",
      body: { user_id: reviewer.user.user_id, roles: ["engineer"] },
    });
    const [sharedDenial] = await Promise.all([
      signoff("D"),
      review.getByRole("button", { name: "Approve Engineering Review", exact: true }).click(),
    ]);
    expect(sharedDenial.status()).toBe(403);
    await expect(review.getByText("Another reviewer must approve")).toBeVisible();
    await expect(review.getByTestId("eco-single-owner-override-btn")).toHaveCount(0);

    await auditor.assertClean(page);
  });
});
