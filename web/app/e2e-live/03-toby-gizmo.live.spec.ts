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

test.describe("Toby at DriftSense Labs", () => {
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

    for (const [id, code, name] of [
      ["V-JLCPCB", "JLCPCB", "JLCPCB Hong Kong Limited"],
      ["V-DHL", "DHL", "DHL Express"],
    ]) {
      await server.apiFetch("/tenants/driftsense-labs/master/vendors", {
        method: "POST",
        body: {
          id, code, name, company: "DRFT", currency: "USD",
          payment_terms_days: 15, track_1099: false, form_1099_type: "none", is_subcontractor: false,
        },
      });
    }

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

    await server.apiFetch("/tenants/driftsense-labs/procure/purchase-orders", {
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
          storage_location: "Assembly rack",
          lines: [{ po_line_no: 1, quantity_received: "100", lot_id: "LOT-JLC-2605" }],
        },
      },
    );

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

  test("keeps an uploaded assembly's clash out of unrelated part histories", async ({ page }, info) => {
    const reviewer = attachLiveAuditor(page);
    await server.authenticatePage(page, "#driftsense-labs/engineering/fit");
    const fit = page.getByTestId("live-cad-fit-runner");
    const model = fit.getByRole("combobox", { name: "Assembly" });
    await model.selectOption(asmMeshFileId);
    await page.getByTestId("run-clash-scan-btn").click();
    const earlier = page.getByTestId("fit-run-history-card");
    await expect(earlier).toContainText("DS-PROBE-V1");
    await fit.locator('input[type="file"]').setInputFiles({
      name: "Tunnel.mesh", mimeType: "application/octet-stream",
      buffer: buildMeshPayload([
        { name: "DS-PROBE-V1", min: [0, 0, 0], max: [12, 12, 12] },
        { name: "Liner", min: [10, 2, 1], max: [18, 7, 9] },
      ]),
    });
    await expect(model.locator("option:checked")).toHaveText("Tunnel.mesh");
    const file = await model.inputValue();
    await expect(page.getByTestId("clash-scan-results-card")).toHaveCount(0);
    await page.getByTestId("run-clash-scan-btn").click();
    await expect(page.getByTestId("clash-scan-verdict")).toContainText("1 clash");
    await expect(earlier.getByRole("row").filter({hasText: "Tunnel.mesh"})).toContainText("File only");
    await page.screenshot({path: info.outputPath("assembly.png")});
    await page.getByTestId("header-new-fit-rule-btn").click();
    await expect(page.getByTestId("fit-rule-part-input")).toHaveValue("");
    await expect(page.getByTestId("fit-rule-gate-eco-checkbox")).not.toBeChecked();
    await page.keyboard.press("Escape");
    await page.reload();
    await expect(earlier.getByRole("row").filter({hasText: "Tunnel.mesh"})).toContainText("File only");
    const path = "/tenants/driftsense-labs/cad/";
    const history = await server.apiFetch<{runs: {file_id: string}[]}>(path + "fit-runs?part_id=DS-PROBE-V1");
    expect(history.runs.map(r => r.file_id)).toEqual([asmMeshFileId]);
    await expect(server.apiFetch(path + "clash-scan", {
      method: "POST", body: { file_id: file, part_id: "DS-PROBE-V1" },
    })).rejects.toThrow(/not linked/);
    await reviewer.assertClean(page);
  });

  test("costs a probe build, verifies fit, allocates freight and approves replenishment", async ({
    page,
  }) => {
    const auditor = attachLiveAuditor(page);

    await server.authenticatePage(page, "#driftsense-labs/engineering/parts");

    await expect(page.getByLabel("Company scope selector")).toHaveValue("driftsense-labs");
    await page.getByText("DS-PROBE-V1", { exact: true }).first().click();
    await expect(page.getByRole("heading", { name: "DS-PROBE-V1" })).toBeVisible();
    const switchStudio = page.getByTestId("studio-switcher");

    const stlBytes = buildAsciiStl({
      name: "asa_enclosure",
      min: [0, 0, 0],
      max: [60, 40, 22],
    });
    const fileUploadPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/tenants/driftsense-labs/files") &&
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

    await expect(page.getByTestId("studio-solids-tree")).toContainText("driftsense enclosure");
    await expect(page.getByTestId("studio-bounds-pill")).toContainText("2.36 × 1.57 × 0.87");
    await expect(page.getByTestId("webgl-3d-stage-card").locator("canvas").first()).toBeVisible();

    const modelRes = await fetch(
      `${server.apiBase}/tenants/driftsense-labs/cad/models/${stlFileId}`,
      { headers: { Cookie: server.cookieHeader } },
    );
    expect(modelRes.status).toBe(200);
    expect(modelRes.headers.get("content-type")).toContain("application/octet-stream");
    const modelBytes = new Uint8Array(await modelRes.arrayBuffer());
    expect(modelBytes.byteLength).toBeGreaterThan(32);

    await switchStudio.click();
    await page.getByTestId("studio-bom").click();
    await page.getByTestId("bom-qty-preset-1000").click();
    const main = page.getByRole("main");
    await expect(page.getByLabel("Build quantity", { exact: true })).toHaveValue("1000");
    await expect(main).toContainText("DS-PCBA-ESP32");
    await expect(main).toContainText("DS-ENCL-ASA");
    await expect(main).toContainText("$18,000.00");
    await expect(page.getByRole("row").filter({ hasText: "DS-PCBA-ESP32" })).toContainText("Short 900");

    await switchStudio.click();
    await page.getByTestId("studio-cad").click();
    await page.getByTestId("sidebar-eng.fit").click();
    const fit = page.getByTestId("live-cad-fit-runner");
    await fit.getByRole("combobox", { name: "Assembly" }).selectOption(asmMeshFileId);
    await fit.getByLabel("Smallest gap in mm").fill("1.0");
    await fit.getByRole("button", { name: "Check one pair" }).click();
    await fit.getByLabel("First solid").selectOption("asa_enclosure");
    await fit.getByLabel("Second solid").selectOption("esp32_pcba");

    const fitRespPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/tenants/driftsense-labs/cad/fit") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("run-cad-fit-btn").click();
    const fitResp = await fitRespPromise;
    expect(fitResp.status()).toBe(200);
    await expect(page.getByTestId("fit-result-FIT-LIVE-001")).toBeVisible();
    await expect(page.getByTestId("fit-result-FIT-LIVE-001")).toContainText("Clear");
    await expect(page.getByTestId("fit-result-FIT-LIVE-001")).toContainText("2.00 mm");
    await page.getByRole("button", { name: "Close Properties Inspector" }).click();

    await page.getByTestId("sidebar-eng.cnc").click();
    await page.getByTestId("additive-fff-tab").click();
    await expect(page.getByTestId("additive-fff-panel")).toBeVisible();
    await expect(page.getByRole("combobox", { name: "Filament", exact: true })).toHaveValue("ASA");
    await page.getByTestId("additive-fff-panel").getByRole("combobox", { name: "3D model" }).selectOption(stlFileId);

    const printRespPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/tenants/driftsense-labs/cad/print") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("run-cad-print-btn").click();
    const printResp = await printRespPromise;
    expect(printResp.status()).toBe(200);
    await expect(page.getByTestId("additive-fff-result")).toBeVisible();
    await expect(page.getByTestId("additive-fff-result")).toContainText(
      "From the 3D model",
    );
    expect(printResp.request().postDataJSON()).toMatchObject({ file_id: stlFileId, material: "ASA" });
    await expect(page.getByTestId("additive-fff-result")).toContainText("per part");

    const engShot = await captureVisualProof(page, "03-toby-gizmo", "engineering");
    expect(fs.statSync(engShot).size).toBeGreaterThan(5_000);

    await switchStudio.click();
    await page.getByTestId("studio-books").click();
    await page.getByTestId("sidebar-books.money-out").click();

    const pdf = Buffer.from("%PDF-1.4\n\xff\x00\xfe", "latin1");
    const [receipt] = await Promise.all([
      page.waitForResponse(res => res.url().endsWith("/books/op/books.receipts.ingest") && res.request().method() === "POST"),
      page.getByTestId("receipt-file-input").setInputFiles({
        name: "supplier-invoice.pdf", mimeType: "application/pdf", buffer: pdf,
      }),
    ]);
    expect(receipt.ok()).toBe(true);
    expect(receipt.request().postDataJSON()).toMatchObject({ content_base64: pdf.toString("base64") });
    await expect(main).toContainText("supplier-invoice.pdf");

    await page.getByRole("button", { name: /POs & Landed Cost/i }).click();
    await expect(page.locator("#lc-po")).toHaveValue("PO-JLC-2026-01");
    await expect(page.getByTestId("landed-goods-receipt")).toHaveValue(/DS-PCBA-ESP32.*Assembly rack.*GR-JLC-001/);
    await expect(page.locator("#lc-freight")).toHaveValue("");
    await expect(page.locator("#lc-tariff")).toHaveValue("");
    await expect(page.getByTestId("capitalize-landed-cost-btn")).toBeDisabled();
    await page.locator("#lc-freight").fill("412.00");
    await page.locator("#lc-tariff").fill("370.00");
    await page.locator("#lc-duty-type").selectOption("tariff");
    await page.locator("#lc-basis").selectOption("by_value");
    await page.getByLabel("Carrier / broker (optional)").selectOption({ label: "DHL Express" });
    await expect(page.getByTestId("capitalize-landed-cost-btn")).toHaveText("Add $782.00 to inventory");

    const landedRespPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/tenants/driftsense-labs/procure/landed-cost") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("capitalize-landed-cost-btn").click();
    const landedResp = await landedRespPromise;
    expect(landedResp.status()).toBe(201);

    const landedReq = landedResp.request().postDataJSON() as {
      po_id: string;
      gr_id: string;
      charges: Array<{
        id: string;
        cost_type: string;
        vendor_id: string;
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
    expect(landedReq.charges[0].vendor_id).toBe("V-DHL");
    expect(landedReq.charges[0].basis).toBe("by_value");
    expect(landedReq.charges[1].cost_type).toBe("tariff");
    expect(landedReq.charges[1].amount).toEqual({ amount: "370.00", currency: "USD" });

    const receiptBalance = async () => {
      const ledger = await server.apiFetch<{
        positions: { storage_location: string; part_id: string; total_value: string; on_hand: string; lot_id: string }[];
      }>("/tenants/driftsense-labs/ledger/stock?part_id=DS-PCBA-ESP32");
      const stock = ledger.positions.find(row => row.lot_id === "LOT-JLC-2605");
      expect(stock?.storage_location).toBe("Assembly rack");
      expect(Number(stock?.on_hand)).toBe(100);
      return Number(stock?.total_value);
    };
    expect(await receiptBalance()).toBe(1480 + 412 + 370);
    await expect(page.getByText("Capitalized $782.00 landed cost onto PO-JLC-2026-01")).toBeVisible();

    await page.locator("#lc-freight").fill("10.00");
    const [additionalFreight] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("/procure/landed-cost") && r.request().method() === "POST"),
      page.getByTestId("capitalize-landed-cost-btn").click(),
    ]);
    expect(additionalFreight.status()).toBe(201);
    expect(await receiptBalance()).toBe(1480 + 412 + 370 + 10);

    await page.getByTestId("sidebar-ops.integrations").click();
    await expect(page.getByTestId("credential-vault-card")).toBeVisible();

    const stripeApiSecret = "sk_test_driftsense_secret_never_leak";
    const stripeWebhookSecret = "whsec_driftsense_super_secret_987654";

    await page.getByTestId("vault-configure-stripe").click();
    const credDrawer = page.getByTestId("credential-vault-drawer");
    await expect(credDrawer).toBeVisible();
    await credDrawer.locator("#cred-api-key").fill(stripeApiSecret);
    await credDrawer.locator("#cred-webhook-secret").fill(stripeWebhookSecret);

    const saveCredPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/tenants/driftsense-labs/integrations/credentials/stripe") &&
        res.request().method() === "PUT",
    );
    await page.getByTestId("save-credential-btn").click();
    expect((await saveCredPromise).status()).toBe(200);
    await expect(credDrawer).toBeHidden();

    await expect(page.getByTestId("vault-row-stripe")).toContainText("Configured");

    const credsApi = await server.apiFetch<Record<string, unknown>>(
      "/tenants/driftsense-labs/integrations/credentials",
    );
    const credsText = JSON.stringify(credsApi);
    expect(credsText).not.toContain(stripeApiSecret);
    expect(credsText).not.toContain(stripeWebhookSecret);

    const visibleTextAfterCreds = await page.evaluate(() => document.body.innerText ?? "");
    expect(visibleTextAfterCreds).not.toContain(stripeApiSecret);
    expect(visibleTextAfterCreds).not.toContain(stripeWebhookSecret);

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

    await page.getByTestId("sidebar-ops.review").click();
    await expect(page.getByRole("heading", { name: "Approvals" })).toBeVisible();

    const reviewBody = await page.evaluate(() => document.body.innerText ?? "");
    expect(reviewBody).not.toMatch(/Ask your agent|Chat with AI|AI Assistant/i);

    const shortageRespPromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/tenants/driftsense-labs/analyzers/shortage") &&
        res.request().method() === "POST",
    );
    await page.getByTestId("run-shortage-analyzer-btn").click();
    expect((await shortageRespPromise).status()).toBe(200);
    await expect(page.getByTestId("analyzer-result-banner")).toBeVisible();

    const propId = staged.proposal.id;
    await expect(page.getByTestId(`proposal-status-${propId}`)).toBeVisible();

    await page.getByRole("button", { name: `Toggle details for ${propId}` }).click();
    const proposal = page.getByTestId(`proposal-detail-${propId}`);
    await expect(proposal).toContainText("Checks passed");
    await expect(proposal).toContainText("DS-PCBA-ESP32");
    await expect(proposal).toContainText("150");

    const batchApprovePromise = page.waitForResponse(
      (res) =>
        res.url().includes("/api/tenants/driftsense-labs/proposals/batch-approve") &&
        res.request().method() === "POST",
    );
    const executePromise = page.waitForResponse(
      (res) =>
        res.url().includes(`/api/tenants/driftsense-labs/proposals/${propId}/execute`) &&
        res.request().method() === "POST",
    );
    await page.getByTestId("batch-approve-btn").click();
    expect((await batchApprovePromise).status()).toBe(200);
    expect((await executePromise).status()).toBe(200);

    await expect(page.getByTestId(`proposal-status-${propId}`)).toHaveText("Applied");

    const proposalsShot = await captureVisualProof(page, "03-toby-gizmo", "proposals");
    expect(fs.statSync(proposalsShot).size).toBeGreaterThan(5_000);

    await auditor.assertClean(page);
  });

  test("remembers the gauge part, saved minimum and measured gap after reopening", async ({ page }, info) => {
    const path = "/tenants/driftsense-labs/";
    const gauge = await server.apiFetch<{ file_id: string; sha256: string }>(path + "files", {
      method: "POST",
      body: {
        company: "DRFT", filename: "Pocket.mesh", mime_type: "application/octet-stream",
        content_base64: buildMeshPayload([
          { name: "Cheek", min: [0, 0, 0], max: [8, 1, 2.5] },
          { name: "Shank", min: [0, 1.2, 0.25], max: [12, 5, 2.25] },
        ]).toString("base64"),
      },
    });
    await server.apiFetch(path + "master/items", {
      method: "POST",
      body: {
        id: "PIN-GAUGE", sku: "PIN-GAUGE", company: "DRFT", name: "Pocket gauge",
        kind: "manufactured", base_unit: "ea", standard_unit_cost_6dp: "0", default_sell_price: "0",
        cad_file: gauge.file_id, cad_digest: gauge.sha256,
      },
    });
    await server.authenticatePage(page, "#driftsense-labs/engineering/fit");
    const fit = page.getByTestId("live-cad-fit-runner");
    const model = fit.getByRole("combobox", { name: "Assembly" });
    await model.selectOption(gauge.file_id);
    await expect(fit).toContainText("PIN-GAUGE");
    await expect(fit).toContainText("2 solids");
    await page.getByTestId("header-new-fit-rule-btn").click();
    await expect(page.getByTestId("fit-rule-part-input")).toHaveValue("PIN-GAUGE");
    await page.getByTestId("fit-rule-name-input").fill("Pocket print tolerance");
    await page.getByTestId("fit-rule-min-mm-input").fill("0.25");
    await page.getByTestId("fit-rule-save-submit-btn").click();
    await expect(page.getByTestId("saved-fit-rules-card")).toContainText("Pocket print tolerance");
    await page.reload();
    await model.selectOption(gauge.file_id);
    const minimum = fit.getByLabel("Smallest gap in mm");
    await expect(minimum).toHaveValue("0.25");
    await page.getByTestId("run-all-fit-rules-btn").click();
    const history = page.getByTestId("fit-run-history-card");
    const row = history.getByRole("row").filter({ hasText: "Pocket.mesh" }).first();
    await expect(row).toContainText("Tight");
    await expect(row).toContainText("0.20 mm gap");
    await expect(row).toContainText("At least 0.25 mm");
    await expect(row).toContainText("PIN-GAUGE");
    await page.getByTestId("run-clash-scan-btn").click();
    await expect(page.getByTestId("clash-scan-verdict")).toContainText("1 tight fit");
    await expect(history.getByRole("row").filter({ hasText: "Pocket.mesh" })).toHaveCount(2);
    await model.selectOption(asmMeshFileId);
    await page.evaluate(id => sessionStorage.setItem("bomcad.fit.focusFileId", id), gauge.file_id);
    await page.reload();
    await expect(model).toHaveValue(gauge.file_id);
    await page.getByTestId("run-cad-fit-btn").click();
    await expect(page.getByTestId("fit-results-table")).toContainText("At least 0.25 mm");
    await page.keyboard.press("Escape");
    await model.selectOption(asmMeshFileId);
    await expect(fit.getByLabel("Smallest gap in mm")).toHaveValue("0.15");
    await expect(page.getByTestId("saved-fit-rules-card")).toHaveCount(0);
    await model.selectOption(gauge.file_id);
    await expect(page.getByTestId("saved-fit-rules-card")).toContainText("Tight at 0.20 mm");
    await page.screenshot({ path: info.outputPath("pocket.png") });
  });
});
