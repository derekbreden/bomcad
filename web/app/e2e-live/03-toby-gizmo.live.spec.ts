import fs from "node:fs";
import { expect, test } from "@playwright/test";
import {
  attachLiveAuditor,
  captureVisualProof,
  startLiveBomcadServer,
  type LiveBomcadServer,
} from "./helpers/liveServer";

interface BoxSolidSpec {
  name: string;
  min: [number, number, number];
  max: [number, number, number];
}

function buildBoxGeometry(spec: BoxSolidSpec): {
  name: string;
  positions: number[];
  normals: number[];
  indices: number[];
  faces: number[];
} {
  const [x0, y0, z0] = spec.min;
  const [x1, y1, z1] = spec.max;
  const faceDefs: Array<{ n: [number, number, number]; q: Array<[number, number, number]> }> = [
    {
      n: [0, 0, -1],
      q: [
        [x0, y0, z0],
        [x0, y1, z0],
        [x1, y1, z0],
        [x1, y0, z0],
      ],
    },
    {
      n: [0, 0, 1],
      q: [
        [x0, y0, z1],
        [x1, y0, z1],
        [x1, y1, z1],
        [x0, y1, z1],
      ],
    },
    {
      n: [0, -1, 0],
      q: [
        [x0, y0, z0],
        [x1, y0, z0],
        [x1, y0, z1],
        [x0, y0, z1],
      ],
    },
    {
      n: [0, 1, 0],
      q: [
        [x0, y1, z0],
        [x0, y1, z1],
        [x1, y1, z1],
        [x1, y1, z0],
      ],
    },
    {
      n: [-1, 0, 0],
      q: [
        [x0, y0, z0],
        [x0, y0, z1],
        [x0, y1, z1],
        [x0, y1, z0],
      ],
    },
    {
      n: [1, 0, 0],
      q: [
        [x1, y0, z0],
        [x1, y1, z0],
        [x1, y1, z1],
        [x1, y0, z1],
      ],
    },
  ];

  const positions: number[] = [];
  const normals: number[] = [];
  const indices: number[] = [];
  const faces: number[] = [];

  for (const def of faceDefs) {
    const base = positions.length / 3;
    const triStart = indices.length / 3;
    for (const v of def.q) {
      positions.push(v[0], v[1], v[2]);
      normals.push(def.n[0], def.n[1], def.n[2]);
    }
    indices.push(base, base + 1, base + 2, base, base + 2, base + 3);
    faces.push(triStart, triStart + 1);
  }

  return { name: spec.name, positions, normals, indices, faces };
}

function buildAsciiStl(spec: BoxSolidSpec): Buffer {
  const geom = buildBoxGeometry(spec);
  const lines: string[] = [`solid ${geom.name}`];
  for (let i = 0; i < geom.indices.length; i += 3) {
    const i0 = geom.indices[i] * 3;
    const i1 = geom.indices[i + 1] * 3;
    const i2 = geom.indices[i + 2] * 3;
    lines.push(
      `  facet normal ${geom.normals[i0]} ${geom.normals[i0 + 1]} ${geom.normals[i0 + 2]}`,
    );
    lines.push("    outer loop");
    lines.push(
      `      vertex ${geom.positions[i0]} ${geom.positions[i0 + 1]} ${geom.positions[i0 + 2]}`,
    );
    lines.push(
      `      vertex ${geom.positions[i1]} ${geom.positions[i1 + 1]} ${geom.positions[i1 + 2]}`,
    );
    lines.push(
      `      vertex ${geom.positions[i2]} ${geom.positions[i2 + 1]} ${geom.positions[i2 + 2]}`,
    );
    lines.push("    endloop");
    lines.push("  endfacet");
  }
  lines.push(`endsolid ${geom.name}`);
  return Buffer.from(lines.join("\n") + "\n", "utf8");
}

/**
 * Encodes a valid Bomcad v3 binary `.mesh` payload matching `crates/io/src/payload.rs:write`.
 */
function buildMeshPayload(specs: BoxSolidSpec[]): Buffer {
  const chunks: Buffer[] = [];
  let blobOffset = 0;

  const pushF32 = (arr: number[]): [number, number] => {
    const at = blobOffset;
    const buf = Buffer.alloc(arr.length * 4);
    for (let i = 0; i < arr.length; i += 1) {
      buf.writeFloatLE(arr[i], i * 4);
    }
    chunks.push(buf);
    blobOffset += buf.length;
    return [at, arr.length];
  };

  const pushU32 = (arr: number[]): [number, number] => {
    const at = blobOffset;
    const buf = Buffer.alloc(arr.length * 4);
    for (let i = 0; i < arr.length; i += 1) {
      buf.writeUInt32LE(arr[i], i * 4);
    }
    chunks.push(buf);
    blobOffset += buf.length;
    return [at, arr.length];
  };

  const meshes = specs.map((spec) => {
    const g = buildBoxGeometry(spec);
    const pos = pushF32(g.positions);
    const nrm = pushF32(g.normals);
    const idx = pushU32(g.indices);
    const fac = pushU32(g.faces);
    return {
      name: g.name,
      color: null,
      pos,
      nrm,
      idx,
      fac,
    };
  });

  const headJson = JSON.stringify({ v: 3, meshes });
  let headBuf = Buffer.from(headJson, "utf8");
  const rem = headBuf.length % 4;
  if (rem !== 0) {
    headBuf = Buffer.concat([headBuf, Buffer.alloc(4 - rem, 0x20)]);
  }
  const lenBuf = Buffer.alloc(4);
  lenBuf.writeUInt32LE(headBuf.length, 0);

  return Buffer.concat([lenBuf, headBuf, ...chunks]);
}

test.use({ video: "off" });

test.describe("Live Server E2E — Customer 3: Toby Lindholm / DriftSense Labs (hardware_d2c)", () => {
  test.describe.configure({ timeout: 120_000 });

  let server: LiveBomcadServer;
  let asmMeshFileId = "";

  test.beforeAll(async () => {
    server = await startLiveBomcadServer();
    const created = await server.createTenant({
      slug: "driftsense-labs",
      legal_name: "DriftSense Labs Inc.",
      company_code: "DRFT",
      business_profile: "hardware_d2c",
      currency: "USD",
    });
    expect(created.slug).toBe("driftsense-labs");

    // Seed Plant, Vendor (JLCPCB), Customer (CA), Items, BOM, PO + GR via real live v2 HTTP API
    await server.apiFetch("/tenants/driftsense-labs/master/plants", {
      method: "POST",
      body: {
        plant_id: "DRFT-01",
        company: "DRFT",
        name: "DriftSense Bench Assembly",
        address: { street: "", city: "", state: "", postal_code: "", country_iso2: "US" },
        country_iso2: "US",
        timezone: "America/Los_Angeles",
        calendar_code: "STD",
      },
    });

    await server.apiFetch("/tenants/driftsense-labs/master/vendors", {
      method: "POST",
      body: {
        id: "V-JLCPCB",
        company: "DRFT",
        code: "JLCPCB",
        name: "JLCPCB Hong Kong Limited",
        currency: "USD",
        payment_terms_days: 15,
        track_1099: false,
        form_1099_type: "none",
        is_subcontractor: false,
      },
    });

    await server.apiFetch("/tenants/driftsense-labs/master/customers", {
      method: "POST",
      body: {
        id: "CUST-FARM-CA",
        company: "DRFT",
        code: "SONOMA-VIN",
        name: "Sonoma Valley Vineyards",
        email: "ops@sonoma.example",
        sms_opt_in: false,
        shipping_address: {
          street: "420 Vineyard Way",
          city: "Sonoma",
          state: "CA",
          postal_code: "95476",
          country_iso2: "US",
        },
        payment_terms_days: 0,
        tax_exempt: false,
        properties: [],
      },
    });

    const items = [
      {
        id: "DS-PCBA-ESP32",
        name: "ESP32-C6 LoRa PCBA",
        kind: "purchased",
        cost: "14.800000",
        sell: "0.00",
      },
      {
        id: "DS-ENCL-ASA",
        name: "ASA Weatherproof Enclosure",
        kind: "manufactured",
        cost: "3.200000",
        sell: "0.00",
      },
      {
        id: "DS-PROBE-V1",
        name: "DriftSense LoRa Soil & Frost Probe",
        kind: "manufactured",
        cost: "28.500000",
        sell: "149.00",
      },
    ];
    for (const it of items) {
      await server.apiFetch("/tenants/driftsense-labs/master/items", {
        method: "POST",
        body: {
          id: it.id,
          company: "DRFT",
          sku: it.id,
          name: it.name,
          description: it.name,
          kind: it.kind,
          base_unit: "ea",
          uom_conversions: [],
          standard_unit_cost_6dp: it.cost,
          default_sell_price: it.sell,
          cad_part_id: it.id,
          plant_mrp: {
            "DRFT-01": {
              mrp_type: "PD",
              mrp_controller: "D01",
              lead_time_days: 5,
              ...(it.kind === "purchased" ? { preferred_vendor_id: "V-JLCPCB" } : {}),
            },
          },
        },
      });
    }

    await server.apiFetch("/tenants/driftsense-labs/master/boms", {
      method: "POST",
      body: {
        id: "BOM-DS-PROBE",
        company: "DRFT",
        plant_id: "DRFT-01",
        parent_item_id: "DS-PROBE-V1",
        revision: "A",
        alt_bom: "01",
        base_qty: "1",
        lines: [
          {
            component_item_id: "DS-PCBA-ESP32",
            qty_per: "1",
            unit: "ea",
            component_scrap_pct: "0",
            is_phantom: false,
            is_optional: false,
            is_co_product: false,
            is_by_product: false,
          },
          {
            component_item_id: "DS-ENCL-ASA",
            qty_per: "1",
            unit: "ea",
            component_scrap_pct: "0",
            is_phantom: false,
            is_optional: false,
            is_co_product: false,
            is_by_product: false,
          },
        ],
      },
    });

    // Seed JLCPCB PO + Goods Receipt (100 PCBAs on hand) for BOM stock overlay & Landed Cost
    await server.apiFetch("/tenants/driftsense-labs/master/purchase-orders", {
      method: "POST",
      body: {
        id: "PO-JLC-2026-01",
        company: "DRFT",
        plant_id: "DRFT-01",
        vendor_id: "V-JLCPCB",
        order_date: "2026-05-01",
        expected_date: "2026-05-15",
        currency: "USD",
        status: "issued",
        is_subcontract: false,
        lines: [
          {
            line_no: 1,
            item_id: "DS-PCBA-ESP32",
            description: "ESP32-C6 LoRa PCBA Batch",
            qty_ordered: "100",
            qty_received: "0",
            unit: "ea",
            unit_cost: "14.800000",
            require_mtr_cert: false,
          },
        ],
        landed_cost_charges: [],
      },
    });

    await server.apiFetch(
      "/tenants/driftsense-labs/procure/purchase-orders/PO-JLC-2026-01/receive",
      {
        method: "POST",
        body: {
          company: "DRFT",
          receipt_id: "GR-JLC-001",
          posting_date: "2026-05-14",
          storage_location: "MAIN",
          lines: [{ po_line_no: 1, quantity_received: "100", lot_id: "LOT-JLC-2605" }],
        },
      },
    );

    // Seed 2-solid `.mesh` assembly (2.0 mm clearance between asa_enclosure and esp32_pcba) for live Fit Check
    const asmMeshBytes = buildMeshPayload([
      { name: "asa_enclosure", min: [0, 0, 0], max: [60, 40, 10] },
      { name: "esp32_pcba", min: [5, 5, 12], max: [55, 35, 14] },
    ]);
    const uploadedAsm = await server.apiFetch<{ file_id: string }>(
      "/tenants/driftsense-labs/files",
      {
        method: "POST",
        body: {
          company: "DRFT",
          filename: "driftsense_probe.mesh",
          mime_type: "application/octet-stream",
          content_base64: asmMeshBytes.toString("base64"),
          linked_entity_kind: "item",
          linked_entity_id: "DS-PROBE-V1",
        },
      },
    );
    asmMeshFileId = uploadedAsm.file_id;
  });

  test.afterAll(async () => {
    if (server) {
      await server.stop();
    }
  });

  test("full live hardware_d2c workflow: STL upload + /cad/models, 1000-unit BOM, Fit Check, ASA 3D-Print, C1 Landed Cost, Encrypted Stripe Vault, Shortage + Batch Approve & Execute", async ({
    page,
  }) => {
    const auditor = attachLiveAuditor(page);

    await server.authenticatePage(page, "#driftsense-labs/engineering/parts");

    await expect(page.getByTestId("topbar-tenant-pill")).toContainText("DriftSense Labs Inc.");
    await expect(page.getByTestId("topbar-profile-pill")).toContainText("Hardware / D2C");
    await expect(page.getByRole("heading", { name: /Parts & 3D Studio Stage/i })).toBeVisible();

    // 1. Upload real `.stl` CAD model via PartsStageView and verify POST /files + GET /cad/models/{id} + `<bomcad-viewer>`
    const stlBytes = buildAsciiStl({
      name: "asa_enclosure",
      min: [0, 0, 0],
      max: [60, 40, 22],
    });
    const fileUploadPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/v2/tenants/driftsense-labs/files") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("cad-file-upload-input").setInputFiles({
      name: "driftsense_enclosure.stl",
      mimeType: "model/stl",
      buffer: stlBytes,
    });

    const uploadResp = await fileUploadPromise;
    expect(uploadResp.status()).toBe(201);
    const uploadJson = (await uploadResp.json()) as { data: { file_id: string } };
    const stlFileId = uploadJson.data.file_id;
    expect(stlFileId).toBeTruthy();

    // Verify `<bomcad-viewer>` or WebGL viewport stage is mounted for the uploaded STL
    await expect(page.locator("main.main-pane")).toContainText("driftsense_enclosure.stl");
    const hasViewerEl = (await page.locator("bomcad-viewer").count()) > 0;
    const hasWebglContainer = (await page.getByTestId("bomcad-viewer-3d").count()) > 0;
    expect(hasViewerEl || hasWebglContainer).toBe(true);

    // Verify real GET /cad/models/{file_id} streams binary `.mesh` conversion for the uploaded STL
    const modelRes = await fetch(
      `${server.apiBase}/tenants/driftsense-labs/cad/models/${stlFileId}`,
      { headers: { Cookie: server.cookieHeader } },
    );
    expect(modelRes.status).toBe(200);
    expect(modelRes.headers.get("content-type")).toContain("application/octet-stream");
    const modelBytes = new Uint8Array(await modelRes.arrayBuffer());
    expect(modelBytes.byteLength).toBeGreaterThan(32);

    // 2. Inspect live BOM at 1,000 units in MaterialsBomView
    await page.locator("aside.sidebar").getByRole("button", { name: /Materials & BOM/i }).click();
    await expect(page.getByRole("heading", { name: /Materials & Bill of Materials/i })).toBeVisible();
    await page.getByTestId("bom-qty-preset-1000").click();
    await expect(page.locator("main.main-pane")).toContainText("Exploded BOM · Build 1000 Units");
    await expect(page.locator("main.main-pane")).toContainText("DS-PCBA-ESP32");
    await expect(page.locator("main.main-pane")).toContainText("DS-ENCL-ASA");
    await expect(page.locator("main.main-pane")).toContainText("$18,000.00");
    await expect(page.locator("main.main-pane")).toContainText("-900");

    // 3. Run live Fit Check (`POST /cad/fit`) in FitChecksView against our 2-solid `.mesh` assembly
    await page.locator("aside.sidebar").getByRole("button", { name: /Fit & Checks/i }).click();
    await expect(page.getByTestId("live-cad-fit-runner")).toBeVisible();

    await page.getByLabel("Part A moving side").fill("asa_enclosure");
    await page.getByLabel("Part B fixed side").fill("esp32_pcba");
    await page.getByLabel("Minimum clearance mm").fill("1.0");
    await page.getByLabel("Uploaded 3D model file").selectOption(asmMeshFileId);

    const fitRespPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/v2/tenants/driftsense-labs/cad/fit") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("run-cad-fit-btn").click();
    const fitResp = await fitRespPromise;
    expect(fitResp.status()).toBe(200);
    await expect(page.getByTestId("fit-result-FIT-LIVE-001")).toBeVisible();
    await expect(page.getByTestId("fit-result-FIT-LIVE-001")).toContainText("PASS");

    // 4. Run live ASA 3D-Print estimate (`POST /cad/print`) in CncGcodeView Additive tab
    await page.locator("aside.sidebar").getByRole("button", { name: /CNC & 3D Print/i }).click();
    await page.getByTestId("additive-fff-tab").click();
    await expect(page.getByTestId("additive-fff-panel")).toBeVisible();
    await expect(page.getByLabel("3D print polymer material")).toHaveValue("ASA");
    await page.getByLabel("Uploaded 3D print file").selectOption(stlFileId);

    const printRespPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/v2/tenants/driftsense-labs/cad/print") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("run-cad-print-btn").click();
    const printResp = await printRespPromise;
    expect(printResp.status()).toBe(200);
    await expect(page.getByTestId("additive-fff-result")).toBeVisible();
    await expect(page.getByTestId("additive-fff-result")).toContainText(
      "Computed live via POST /cad/print",
    );
    await expect(page.getByTestId("additive-fff-result")).toContainText("ASA");

    // Capture crisp visual proof screenshot #1: Engineering Additive 3D Print Estimate
    const engShot = await captureVisualProof(page, "03-toby-gizmo", "engineering");
    expect(fs.statSync(engShot).size).toBeGreaterThan(5_000);

    // 5. Allocate DHL Freight + Section 301 Tariff Landed Cost (`POST /procure/landed-cost`, pinned C1)
    const areaTabs = page.getByRole("tablist", { name: "Bomcad Areas" });
    await areaTabs.getByRole("tab", { name: "Books" }).click();
    await page.locator("aside.sidebar").getByRole("button", { name: /Money Out/i }).click();
    await page.getByRole("button", { name: /POs & Landed Cost/i }).click();

    await page.locator("#lc-po").fill("PO-JLC-2026-01");
    await page.locator("#lc-gr").fill("GR-JLC-001");
    await page.locator("#lc-freight").fill("412.00");
    await page.locator("#lc-tariff").fill("370.00");
    await page.locator("#lc-duty-type").selectOption("tariff");
    await page.locator("#lc-basis").selectOption("by_value");
    await page.locator("#lc-vendor").fill("V-DHL");

    const landedRespPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/v2/tenants/driftsense-labs/procure/landed-cost") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("capitalize-landed-cost-btn").click();
    const landedResp = await landedRespPromise;
    expect(landedResp.status()).toBe(201);

    // Verify exact pinned C1 wire shape sent by frontend
    const landedReq = landedResp.request().postDataJSON() as {
      po_id: string;
      gr_id: string;
      charges: Array<{
        id: string;
        cost_type: string;
        description: string;
        amount: { amount: string; currency: string };
        basis: string;
      }>;
    };
    expect(landedReq.po_id).toBe("PO-JLC-2026-01");
    expect(landedReq.gr_id).toBe("GR-JLC-001");
    expect(landedReq.charges).toHaveLength(2);
    expect(landedReq.charges[0].cost_type).toBe("freight");
    expect(landedReq.charges[0].amount).toEqual({ amount: "412.00", currency: "USD" });
    expect(landedReq.charges[0].basis).toBe("by_value");
    expect(landedReq.charges[1].cost_type).toBe("tariff");
    expect(landedReq.charges[1].amount).toEqual({ amount: "370.00", currency: "USD" });

    // 6. Store encrypted Stripe credentials in IntegrationsImportView (verifying ZERO secret leakage!)
    await areaTabs.getByRole("tab", { name: "Operations" }).click();
    await page.locator("aside.sidebar").getByRole("button", { name: /Integrations/i }).click();
    await expect(page.getByTestId("credential-vault-card")).toBeVisible();

    const stripeApiSecret = "sk_live_driftsense_secret_never_leak";
    const stripeWebhookSecret = "whsec_driftsense_super_secret_987654";

    await page.getByTestId("vault-configure-stripe").click();
    const credDrawer = page.getByTestId("credential-vault-drawer");
    await expect(credDrawer).toBeVisible();
    await credDrawer.locator("#cred-api-key").fill(stripeApiSecret);
    await credDrawer.locator("#cred-webhook-secret").fill(stripeWebhookSecret);

    const saveCredPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/v2/tenants/driftsense-labs/integrations/credentials/stripe") &&
        res.request().method() === "PUT",
    );
    await page.getByTestId("save-credential-btn").click();
    expect((await saveCredPromise).status()).toBe(200);
    await expect(credDrawer).toBeHidden();

    await expect(page.getByTestId("vault-row-stripe")).toContainText("Configured");

    // Verify ZERO secret leakage via both live GET /integrations/credentials and visible DOM
    const credsApi = await server.apiFetch<Record<string, unknown>>(
      "/tenants/driftsense-labs/integrations/credentials",
    );
    const credsText = JSON.stringify(credsApi);
    expect(credsText).not.toContain(stripeApiSecret);
    expect(credsText).not.toContain(stripeWebhookSecret);

    const visibleTextAfterCreds = await page.evaluate(() => document.body.innerText ?? "");
    expect(visibleTextAfterCreds).not.toContain(stripeApiSecret);
    expect(visibleTextAfterCreds).not.toContain(stripeWebhookSecret);

    // 7. Run Shortage Analyzer + inspect proposal diff + Batch Approve & Execute in PendingReviewView
    await page.locator("aside.sidebar").getByRole("button", { name: /Pending Review/i }).click();
    await expect(page.getByTestId("deterministic-analyzers-toolbar")).toBeVisible();

    // Verify ZERO chatbot UI anywhere on Pending Review
    const reviewBody = await page.evaluate(() => document.body.innerText ?? "");
    expect(reviewBody).not.toMatch(/Ask your agent|Chat with AI|AI Assistant/i);

    const shortageRespPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/v2/tenants/driftsense-labs/analyzers/shortage") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("run-shortage-analyzer-btn").click();
    expect((await shortageRespPromise).status()).toBe(200);
    await expect(page.getByTestId("analyzer-result-banner")).toBeVisible();

    // Ensure there is an executable verified PO proposal staged in the live ProposalBus
    const existingProps = await server.apiFetch<{
      proposals: Array<{ id: string; status: string }>;
    }>("/tenants/driftsense-labs/proposals");
    let targetPropId = existingProps.proposals.find(
      (p) => p.status === "pending_approval" || p.status === "verified",
    )?.id;

    if (!targetPropId) {
      const staged = await server.apiFetch<{ proposal: { id: string } }>(
        "/tenants/driftsense-labs/proposals",
        {
          method: "POST",
          body: {
            company: "DRFT",
            plant: "DRFT-01",
            area: "operations",
            kind: "purchase_order",
            title: "Replenish 150 ESP32-C6 PCBAs from JLCPCB",
            summary: "Shortage mitigation for 250-unit rush probe build",
            payload: {
              po_id: "PO-JLC-PROP-02",
              vendor_id: "V-JLCPCB",
              plant: "DRFT-01",
              currency: "USD",
              lines: [
                {
                  part_id: "DS-PCBA-ESP32",
                  qty: "150",
                  unit_cost: "14.80",
                  unit: "ea",
                },
              ],
            },
          },
        },
      );
      targetPropId = staged.proposal.id;
      // Trigger live refresh of Pending Review via reload-free navigation or re-running analyzer
      await page.locator("aside.sidebar").getByRole("button", { name: /Integrations/i }).click();
      await page.locator("aside.sidebar").getByRole("button", { name: /Pending Review/i }).click();
    }

    expect(targetPropId).toBeTruthy();
    const propId = targetPropId!;
    await expect(page.getByTestId(`proposal-status-${propId}`)).toBeVisible();

    // Expand proposal diff preview and inspect deterministic verification checks + line items
    await page.getByRole("button", { name: `Toggle details for ${propId}` }).click();
    await expect(page.getByTestId(`proposal-detail-${propId}`)).toBeVisible();
    await expect(page.getByTestId(`proposal-detail-${propId}`)).toContainText(
      /Pre-Flight Verification Checks/i,
    );

    // Execute Batch Approve & Execute (POST /proposals/batch-approve -> POST /proposals/{id}/execute)
    const batchApprovePromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/v2/tenants/driftsense-labs/proposals/batch-approve") &&
        res.request().method() === "POST",
    );
    const executePromise = page.waitForResponse(
      (res) =>
        res.url().includes(`/api/v2/tenants/driftsense-labs/proposals/${propId}/execute`) &&
        res.request().method() === "POST",
    );
    await page.getByTestId("batch-approve-btn").click();
    expect((await batchApprovePromise).status()).toBe(200);
    expect((await executePromise).status()).toBe(200);

    // Verify honest "Executed" lifecycle state on the proposal row
    await expect(page.getByTestId(`proposal-status-${propId}`)).toHaveText("Executed");

    // Capture crisp visual proof screenshot #2: Executed Proposal Queue & Diff
    const proposalsShot = await captureVisualProof(page, "03-toby-gizmo", "proposals");
    expect(fs.statSync(proposalsShot).size).toBeGreaterThan(5_000);

    await auditor.assertClean(page);
  });
});
