import { expect, test } from "@playwright/test";
import {
  attachLiveAuditor,
  captureVisualProof,
  startLiveBomcadServer,
  type LiveBomcadServer,
} from "./helpers/liveServer";

test.use({ video: "off" });

test.describe("Elena at Prairie Valve", () => {
  let server: LiveBomcadServer;

  test.beforeAll(async () => {
    server = await startLiveBomcadServer();
  });

  test.afterAll(async () => {
    await server?.stop();
  });

  test("traces a late shipment, converts planned orders and checks an outage across two plants", async ({
    page,
  }) => {
    const tenant = "prairie-valve";
    await server.createTenant({
      slug: tenant,
      legal_name: "Prairie Valve & Fluid Systems Inc.",
      company_code: "PVFS",
      business_profile: "enterprise_mfg",
      currency: "USD",
    });

    for (const [plant_id, name] of [
      ["P100", "Cedar Rapids CNC & Assembly"],
      ["P200", "Des Moines Foundry"],
    ]) {
      await server.apiFetch(`/tenants/${tenant}/master/plants`, {
        method: "POST",
        body: {
          plant_id,
          company: "PVFS",
          name,
          address: { street: "100 Valve Way", city: "Cedar Rapids", state: "IA", postal_code: "52404", country_iso2: "US" },
          country_iso2: "US",
          timezone: "America/Chicago",
          calendar_code: "STD",
        },
      });
    }

    for (const [id, name, is_subcontractor] of [
      ["V-FORGE", "Midwest Steel Forging", false],
      ["V-CHROME", "Iowa Hard Chrome Plating", true],
    ] as const) {
      await server.apiFetch(`/tenants/${tenant}/master/vendors`, {
        method: "POST",
        body: {
          id,
          company: "PVFS",
          code: id,
          name,
          currency: "USD",
          payment_terms_days: 30,
          track_1099: false,
          form_1099_type: "none",
          is_subcontractor,
        },
      });
    }

    await server.apiFetch(`/tenants/${tenant}/master/customers`, {
      method: "POST",
      body: {
        id: "CUST-CAT",
        company: "PVFS",
        code: "CAT-IND",
        name: "Caterpillar Industrial Hydraulics",
        email: "scm@cat.example",
        sms_opt_in: false,
        payment_terms_days: 30,
        credit_limit: "500000.00",
        tax_exempt: true,
        exemption_cert_no: "IA-MFG-001",
        properties: [],
      },
    });

    for (const [id, code, name, alternate_wc_id] of [
      ["WC-CNC-5X", "CNC5X1", "5-Axis Horizontal Machining Center #1", "WC-CNC-5X-B"],
      ["WC-CNC-5X-B", "CNC5X2", "5-Axis Horizontal Machining Center #2 (Alternate)", null],
    ] as const) {
      await server.apiFetch(`/tenants/${tenant}/master/work-centers`, {
        method: "POST",
        body: {
          id,
          company: "PVFS",
          plant_id: "P100",
          code,
          name,
          daily_capacity_minutes: 480,
          shifts_per_day: 2,
          machine_count: 1,
          labor_rate_per_hr: "78.00",
          setup_rate_per_hr: "96.00",
          machine_overhead_rate_per_hr: "110.00",
          alternate_wc_id,
          equipment_ids: [`EQ-${code}`],
        },
      });
    }

    const items = [
      {
        id: "VLV-MANIFOLD",
        company: "PVFS",
        sku: "VLV-MANIFOLD",
        name: "High-Pressure Hydraulic Manifold",
        description: "5-axis machined manifold assembly",
        kind: "manufactured",
        base_unit: "ea",
        uom_conversions: [],
        standard_unit_cost_6dp: "420.000000",
        default_sell_price: "890.00",
        plant_mrp: {
          P100: { mrp_type: "PD", mrp_controller: "M01", lead_time_days: 3, safety_stock: "0" },
        },
      },
      {
        id: "CAST-HOUSING",
        company: "PVFS",
        sku: "CAST-HOUSING",
        name: "Ductile Iron Valve Casting",
        description: "Cast in P200 Des Moines, STO transferred to P100",
        kind: "manufactured",
        base_unit: "ea",
        uom_conversions: [],
        standard_unit_cost_6dp: "95.000000",
        default_sell_price: "0.00",
        plant_mrp: {
          P100: {
            mrp_type: "PD",
            mrp_controller: "M01",
            lead_time_days: 2,
            safety_stock: "0",
            special_procurement: "sto_transfer40",
            source_plant: "P200",
          },
          P200: { mrp_type: "PD", mrp_controller: "F01", lead_time_days: 2, safety_stock: "0" },
        },
      },
      {
        id: "SPOOL-CHROME",
        company: "PVFS",
        sku: "SPOOL-CHROME",
        name: "Hard-Chrome Plated Valve Spool",
        description: "Subcontracted via V-CHROME (SOBSL=30)",
        kind: "purchased",
        base_unit: "ea",
        uom_conversions: [],
        standard_unit_cost_6dp: "65.000000",
        default_sell_price: "0.00",
        plant_mrp: {
          P100: {
            mrp_type: "PD",
            mrp_controller: "B02",
            lead_time_days: 3,
            safety_stock: "0",
            special_procurement: "subcontract30",
            preferred_vendor_id: "V-CHROME",
          },
        },
      },
      {
        id: "FORG-4140",
        company: "PVFS",
        sku: "FORG-4140",
        name: "4140 Forged Valve Flange",
        description: "Purchased forging with BSTRF=10 rounding",
        kind: "purchased",
        base_unit: "ea",
        uom_conversions: [],
        standard_unit_cost_6dp: "48.000000",
        default_sell_price: "0.00",
        plant_mrp: {
          P100: {
            mrp_type: "PD",
            mrp_controller: "B01",
            lead_time_days: 3,
            safety_stock: "0",
            rounding_value: "10",
            preferred_vendor_id: "V-FORGE",
          },
        },
      },
      {
        id: "SEAL-VITON",
        company: "PVFS",
        sku: "SEAL-VITON",
        name: "Viton O-Ring Seal Kit",
        description: "VB reorder point + HB Replenish-to-Max",
        kind: "purchased",
        base_unit: "ea",
        uom_conversions: [],
        standard_unit_cost_6dp: "4.500000",
        default_sell_price: "0.00",
        plant_mrp: {
          P100: {
            mrp_type: "VB",
            lot_sizing: "HB",
            mrp_controller: "B01",
            lead_time_days: 2,
            safety_stock: "20",
            reorder_point: "50",
            max_stock_level: "120",
            preferred_vendor_id: "V-FORGE",
          },
        },
      },
      {
        id: "SWARF-BRASS",
        company: "PVFS",
        sku: "SWARF-BRASS",
        name: "Machining Turnings / Swarf By-Product",
        description: "Negative BOM by-product returned for foundry remelt",
        kind: "raw_bar_stock",
        base_unit: "kg",
        uom_conversions: [],
        standard_unit_cost_6dp: "2.500000",
        default_sell_price: "0.00",
        plant_mrp: {
          P100: { mrp_type: "ND", mrp_controller: "M01", safety_stock: "0" },
        },
      },
    ];
    for (const item of items) {
      await server.apiFetch(`/tenants/${tenant}/master/items`, {
        method: "POST",
        body: item,
      });
    }

    await server.apiFetch(`/tenants/${tenant}/master/boms`, {
      method: "POST",
      body: {
        id: "BOM-VLV-MANIFOLD",
        company: "PVFS",
        plant_id: "P100",
        parent_item_id: "VLV-MANIFOLD",
        revision: "B",
        alt_bom: "01",
        base_qty: "1",
        lines: [
          { component_item_id: "CAST-HOUSING", qty_per: "1", unit: "ea", component_scrap_pct: "0", is_phantom: false, operation_seq: 10 },
          { component_item_id: "SPOOL-CHROME", qty_per: "1", unit: "ea", component_scrap_pct: "0", is_phantom: false, operation_seq: 10 },
          { component_item_id: "FORG-4140", qty_per: "1", unit: "ea", component_scrap_pct: "0", is_phantom: false, operation_seq: 10 },
          { component_item_id: "SWARF-BRASS", qty_per: "-0.5", unit: "kg", component_scrap_pct: "0", is_phantom: false, operation_seq: 10, is_by_product: true },
        ],
      },
    });

    await server.apiFetch(`/tenants/${tenant}/master/routings`, {
      method: "POST",
      body: {
        id: "RT-VLV-MANIFOLD",
        company: "PVFS",
        plant_id: "P100",
        item_id: "VLV-MANIFOLD",
        revision: "B",
        ops: [
          {
            op_seq: 10,
            name: "5-Axis CNC Manifold Machining",
            work_center_id: "WC-CNC-5X",
            setup_minutes: "45",
            run_minutes_per_unit: "25",
            is_outside_process: false,
          },
        ],
      },
    });

    await server.apiFetch(`/tenants/${tenant}/procure/purchase-orders`, {
      method: "POST",
      body: {
        id: "PO-4500091200",
        company: "PVFS",
        plant_id: "P100",
        vendor_id: "V-FORGE",
        order_date: "2026-05-20",
        expected_date: "2026-06-25",
        currency: "USD",
        status: "issued",
        is_subcontract: false,
        lines: [
          {
            line_no: 1,
            item_id: "FORG-4140",
            description: "4140 Valve Flange Forgings",
            qty_ordered: "20",
            qty_received: "0",
            unit: "ea",
            unit_cost: "48.000000",
            require_mtr_cert: false,
          },
        ],
        landed_cost_charges: [],
      },
    });

    await server.apiFetch(`/tenants/${tenant}/master/sales-orders`, {
      method: "POST",
      body: {
        id: "SO-CAT-1001",
        company: "PVFS",
        plant_id: "P100",
        customer_id: "CUST-CAT",
        customer_po: "CAT-PO-7789",
        order_date: "2026-06-01",
        requested_date: "2026-06-16",
        currency: "USD",
        payment_terms_days: 30,
        status: "confirmed",
        lines: [
          {
            line_no: 1,
            item_id: "VLV-MANIFOLD",
            description: "Hydraulic Valve Manifold",
            qty_ordered: "20",
            qty_shipped: "0",
            unit: "ea",
            unit_price: "890.00",
            requested_date: "2026-06-16",
          },
        ],
      },
    });

    const auditor = attachLiveAuditor(page, {
      allowHttpStatuses: [{ urlPattern: /\/hana\/coverage$/, status: 404 }],
    });

    await server.authenticatePage(page, `#tenants/${tenant}/operations/inventory`);
    await page.getByTestId("sidebar-ops.planning").click();
    await expect(page.getByRole("heading", { name: "Planning" })).toBeVisible();

    await page.getByLabel("Planning date").fill("2026-06-01");
    const [mrpRunRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/mrp/run`) && res.request().method() === "POST",
      ),
      page.getByTestId("run-mrp-btn").click(),
    ]);
    expect(mrpRunRes.status()).toBe(200);

    const exceptions = page.getByRole("tab", { name: /^Exceptions/ });
    await expect(exceptions).toHaveAttribute("aria-selected", "true");
    const main = page.getByRole("main");
    const exceptionRows = main.getByRole("row");
    await expect(exceptionRows.filter({ hasText: "VLV-MANIFOLD" })).toContainText("P100");
    await expect(exceptionRows.filter({ hasText: "P200" }).first()).toContainText("CAST-HOUSING");
    await expect(main).not.toContainText("US-01");
    await expect(main).toContainText(/Critical|Warning/i);
    const late = exceptionRows.filter({ hasText: "FORG-4140" }).first();
    await expect(late).toContainText(/late|pull in/i);

    const supply = page.getByRole("tab", { name: "Supply & Demand" });
    await supply.click();
    const schedule = page.getByTestId("supply-demand-table");
    await expect(schedule).toContainText("VLV-MANIFOLD");
    await schedule.getByRole("row").filter({ hasText: "PO-4500091200" }).getByRole("button", { name: "Trace" }).first().click();
    const pegDrawer = page.getByTestId("mrp-pegging-drawer");
    await expect(pegDrawer).toContainText("SO-CAT-1001");
    await pegDrawer.getByRole("button", { name: /Close/i }).first().click();
    await expect(pegDrawer).toBeHidden();

    const short = schedule.getByRole("row").filter({ hasText: "P200 can send 0 of CAST-HOUSING" }).first();
    await expect(short.getByRole("button", { name: "Check stock" })).toBeVisible();
    await expect(short.getByRole("checkbox")).toHaveCount(0);
    const ploCheckboxes = schedule.getByRole("checkbox", { name: /^Select / });
    await expect(ploCheckboxes.first()).toBeVisible();
    const ploCountBefore = await ploCheckboxes.count();
    expect(ploCountBefore).toBeGreaterThanOrEqual(2);

    const convertedDocRefs: string[] = [];
    const pickCount = Math.min(ploCountBefore, 4);
    for (let i = 0; i < pickCount; i++) {
      const cb = ploCheckboxes.nth(i);
      const label = (await cb.getAttribute("aria-label")) ?? "";
      const ref = label.replace(/^Select\s+/, "").trim();
      if (ref) convertedDocRefs.push(ref);
      await cb.check();
    }

    const batchBtn = page.getByTestId("batch-convert-plo-btn");
    await expect(batchBtn).toBeVisible();
    const [batchRes] = await Promise.all([
      page.waitForResponse(
        (res) =>
          res.url().includes(`/tenants/${tenant}/mrp/planned-orders/batch-convert`) &&
          res.request().method() === "POST",
      ),
      batchBtn.click(),
    ]);
    expect(batchRes.status()).toBe(201);
    const batchJson = (await batchRes.json()) as {
      ok: boolean;
      data: { converted_count: number; failed_count: number; converted: Array<{ planned_order_id: string; converted_id: string }> };
    };
    expect(batchJson.ok).toBe(true);
    expect(batchJson.data.converted_count).toBe(pickCount);
    expect(batchJson.data.failed_count).toBe(0);
    expect(batchJson.data.converted.map(doc => doc.planned_order_id).sort()).toEqual(convertedDocRefs.sort());
    expect(new Set(batchJson.data.converted.map(doc => doc.converted_id)).size).toBe(pickCount);

    await page.reload({ waitUntil: "domcontentloaded" });
    await page.getByLabel("Planning date").fill("2026-06-01");
    await supply.click();
    await expect(schedule).toContainText("SO-CAT-1001");

    for (const ref of convertedDocRefs) {
      await expect(schedule.getByRole("checkbox", { name: "Select " + ref, exact: true })).toHaveCount(0);
    }
    expect(await ploCheckboxes.count()).toBeLessThanOrEqual(ploCountBefore - pickCount);

    await page.getByRole("tab", { name: "Capacity" }).click();
    await expect(page.getByRole("heading", { name: "Work center capacity schedule" })).toBeVisible();
    await expect(page.getByText("WC-CNC-5X").first()).toBeVisible();
    await expect(page.getByText("WC-CNC-5X-B").first()).toBeVisible();

    await page.getByTestId("open-breakdown-drawer-btn").click();
    const bdDrawer = page.getByTestId("pm-breakdown-drawer");
    await expect(bdDrawer).toBeVisible();
    await bdDrawer.locator("#bd-wc").fill("WC-CNC-5X");
    await bdDrawer.locator("#bd-desc").fill("Main spindle bearing seizure");
    await bdDrawer.locator("#bd-start").fill("2026-06-02");
    await bdDrawer.locator("#bd-end").fill("2026-06-06");
    await bdDrawer.locator("#bd-hours").fill("32");

    const [bdRes] = await Promise.all([
      page.waitForResponse(
        (res) =>
          res.url().includes(`/tenants/${tenant}/maintenance/breakdowns`) &&
          res.request().method() === "POST",
      ),
      bdDrawer.getByRole("button", { name: /Log Breakdown/i }).click(),
    ]);
    expect(bdRes.status()).toBe(201);
    await expect(bdDrawer).toBeHidden();
    await expect(page.getByText(/Main spindle bearing seizure/i)).toBeVisible();

    const shotPath = await captureVisualProof(page, "02-elena-mrp", "planning");
    expect(shotPath).toContain("02-elena-mrp-planning.png");

    await page.getByRole("tab", { name: "What-if" }).click();
    await expect(page.getByRole("heading", { name: "What-if simulator" })).toBeVisible();
    await page.locator("#whatif-part").fill("VLV-MANIFOLD");
    await page.locator("#whatif-wc").fill("WC-CNC-5X");

    await page.locator("#whatif-demand").fill("25");
    await page.locator("#whatif-outage").fill("8");
    await page.locator("#whatif-leadtime").fill("5");

    const [whatIfReq, whatIfRes] = await Promise.all([
      page.waitForRequest(
        (req) => req.url().includes(`/tenants/${tenant}/mrp/what-if`) && req.method() === "POST",
      ),
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/mrp/what-if`) && res.request().method() === "POST",
      ),
      page.getByTestId("run-whatif-btn").click(),
    ]);
    expect(whatIfRes.status()).toBe(200);
    const sentPayload = whatIfReq.postDataJSON() as { deltas?: unknown[] };
    expect(sentPayload.deltas).toHaveLength(3);

    await expect(main).toContainText("Simulated Shortages");
    await expect(main).toContainText("3 deltas");
    await expect(main).not.toContainText("[object Object]");

    await auditor.assertClean(page);
  });
});
