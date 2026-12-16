import { test, expect, type Download } from "@playwright/test";
import { createRequire } from "node:module";
import fs from "node:fs/promises";
import path from "node:path";
import { startLiveBomcadServer } from "./helpers/liveServer";
import { todayIsoDate } from "../src/lib/format";
import type { ItemRecord } from "../src/types/domain";
import type { Plate } from "../src/areas/engineering/plate/drawing";

async function drawing(download: Download) {
  return JSON.parse(await fs.readFile(await download.path(), "utf-8")) as Plate;
}

async function verifySolid(bytes: Buffer, drawing: Plate) {
  const require = createRequire(new URL("../../../step/package.json", import.meta.url));
  const occt = await require("occt-import-js")();
  const imported = occt.ReadStepFile(bytes, {
    linearUnit: "millimeter", linearDeflectionType: "absolute_value", linearDeflection: 0.002, angularDeflection: 0.04,
  });
  expect(imported.success).toBe(true);
  expect(imported.meshes).toHaveLength(1);
  const solid = imported.meshes[0];
  const v: number[] = solid.attributes.position.array, t: number[] = solid.index.array;
  let volume = 0;
  const edges = new Map<string, number>();
  const key = (i: number) => v.slice(i, i + 3).map(n => Math.round(n * 1e5)).join(",");
  for (let i = 0; i < t.length; i += 3) {
    const [a, b, c] = t.slice(i, i + 3).map(n => 3 * n);
    volume += v[a] * (v[b + 1] * v[c + 2] - v[b + 2] * v[c + 1])
      + v[a + 1] * (v[b + 2] * v[c] - v[b] * v[c + 2])
      + v[a + 2] * (v[b] * v[c + 1] - v[b + 1] * v[c]);
    for (const [start, end] of [[a, b], [b, c], [c, a]]) {
      const x = key(start), y = key(end);
      const edge = x < y ? x + ";" + y : y + ";" + x;
      edges.set(edge, (edges.get(edge) ?? 0) + (x < y ? 1 : -1));
    }
  }
  expect([...edges.values()].filter(n => n !== 0)).toEqual([]);
  const { width, height, thickness, holes } = drawing;
  const expected = thickness * (width * height - Math.PI * holes.reduce((n, h) => n + h.diameter ** 2 / 4, 0));
  expect(Math.abs(volume / 6 - expected) / expected).toBeLessThan(0.00002);
  for (const h of holes) {
    const levels = new Set<number>();
    for (let i = 0; i < v.length; i += 3) {
      const r = Math.hypot(v[i] - h.x, v[i + 1] - h.y);
      if (Math.abs(r - h.diameter / 2) < 0.0001) levels.add(v[i + 2]);
    }
    expect(levels).toEqual(new Set([0, thickness]));
  }
}

test("a shop offers three quantities, makes twelve reviewed plates and prices eight more", async ({page}, info) => {
  const server = await startLiveBomcadServer();
  try {
    await server.apiFetch("/tenants/seed-sample", { method: "POST", body: { sample: "hardware_d2c", slug: "shop" } });
    const api = "/tenants/shop/";
    const { data } = await server.apiFetch<{data: ItemRecord}>(api + "master/items/SP-UNIT-01");
    const company = data.company, plant = "SP-US01";
    const assembly = { ...data, id: "MOTOR-160", sku: "MOTOR-160", name: "Motor plate",
      cad_file: null, cad_part_id: null, revision: "A" };
    await server.apiFetch(api + "master/items", { method: "POST", body: assembly });
    await server.apiFetch(api + "ledger/opening-stock", { method: "POST", body: {
      company, plant, posting_date: todayIsoDate(), rows: [{
        part_id: "AL-160", name: "6061-T6 blank, 160 × 100 × 8 mm", storage_location: "MAIN", unit: "ea", qty: "12", unit_cost: "10",
      }],
    }});
    await server.apiFetch(api + "master/boms", { method: "POST", body: {
      id: "BOM-MOTOR", company, plant_id: plant, parent_item_id: assembly.id, revision: "A", alt_bom: "01",
      base_qty: "1", lines: [{ component_item_id: "AL-160", qty_per: "1", unit: "ea" }],
    }});
    await server.authenticatePage(page, "#shop/engineering/parts");
    await page.goto(server.url + "/?tenant=shop#engineering/parts?tab=plate");
    const button = (name: string) => page.getByRole("button", {name, exact: true});
    const field = (name: string) => page.getByLabel(name, {exact: true});
    const plate = page.getByRole("dialog", {name: "Mounting plate"});
    const download = async (label: string) => {
      const got = page.waitForEvent("download");
      await button(label).click();
      return got;
    };
    const shot = (name: string) => page.screenshot({path: info.outputPath(name + ".png")});
    await field("H1 X").fill("16.1501");
    await expect(plate).toContainText("Short by 0.0001 mm");
    await expect(button("STEP")).toBeDisabled();
    await expect(button("Use with BOM")).toBeDisabled();
    await shot("limit");
    await field("H1 X").fill("16");
    await button("Open drawing").click();
    await field("Open DXF or plate design").setInputFiles(path.resolve("../../docs/mounting-plate/Motor-mount-B.plate.json"));
    await expect(plate).toContainText("Added H6");
    await button("Use drawing").click();
    await field("Plate quantity").fill("12");
    await field("H6 X").fill("43");
    await button("Undo plate edit").click();
    await expect(field("H6 X")).toHaveValue("42");
    await button("Redo plate edit").click();
    await expect(field("H6 X")).toHaveValue("43");
    await field("Rev").fill("C");
    await shot("plate");
    const proposed = await drawing(await download("Save design"));
    expect(proposed.holes.at(-1)).toMatchObject({id: "H6", x: 43, y: 40, diameter: 9});
    const solid = await download("STEP");
    const solidContents = await fs.readFile(await solid.path());
    await solid.saveAs(info.outputPath("Motor-mount-C.step"));
    await verifySolid(solidContents, proposed);
    await (await download("DXF")).saveAs(info.outputPath("Motor-mount-C.dxf"));
    await button("Open drawing").click();
    await button("Save to vault").click();
    await expect(plate).toContainText("as a working drawing");
    await button("Back to plate").click();
    await button("Use with BOM").click();
    await field("Plate assembly").selectOption("BOM-MOTOR");
    await plate.getByRole("button", {name:"Preview change"}).click();
    const preview = page.getByRole("dialog", {name: "Preview change"});
    await expect(preview.getByLabel("Study batch")).toHaveValue("12");
    await expect(preview).toContainText("Motor mount · Rev C");
    await preview.getByLabel("Reason for the change").fill("Internal fixture notes.");
    await button("Add machine time").click();
    await preview.getByLabel("Setup min").fill("24");
    await preview.getByLabel("Min per unit").fill("2");
    await preview.getByLabel("Rate $/hr").fill("60");
    await preview.getByLabel("Target margin (%)").fill("30");
    await expect(preview.getByLabel("Unit price", {exact:true})).toHaveValue("20.00");
    await shot("study");
    await button("Compare batches").click();
    const options = page.getByRole("region", {name: "Batch comparison"});
    for (const [i, q] of ["1", "12", "50"].entries()) await options.getByLabel("Batch option " + (i + 1)).fill(q);
    for (const price of ["$51.43", "$240.00", "$891.50"]) await expect(options).toContainText(price);
    await page.setViewportSize({width:1440, height:1100});
    await options.screenshot({path: info.outputPath("compare.png")});
    await button("Offer these quantities").click();
    await page.getByTestId("std-quote-customer-select").selectOption("C-RANCH");
    await expect(field("Unit price for 12")).toHaveValue("20.00");
    await expect(field("Unit price for 50")).toHaveValue("17.83");
    await shot("pricing");
    await page.getByTestId("save-standard-quote-btn").click();
    await expect(page.locator(".sq-paper")).toContainText("Motor mount · Rev C");
    await expect(page.locator(".sq-paper")).toContainText("$240.00");
    await expect(page.locator(".sq-paper")).not.toContainText(/Internal fixture|shop rate|machine time|minute/i);
    await page.getByText("Machine time · Internal").click();
    await expect(page.getByLabel("Internal machining estimate")).toContainText("2 h 4 min");
    const customerDocument = page.waitForEvent("download");
    await button("Download PDF").click();
    await (await customerDocument).saveAs(info.outputPath("customer.pdf"));
    await shot("offer");
    await page.setViewportSize({width:1440, height:900});
    await button("Record as sent").click();
    await button("I sent this quote").click();
    await button("Record acceptance").click();
    await page.getByRole("radio", {name: /12 ea/}).check();
    await page.getByLabel("Customer reference or PO").fill("RANCH-788");
    await button("Customer accepted").click();
    await button("Send for verification").click();
    const confirm = page.getByTestId("issue-transition-confirm-btn");
    await expect(page.getByRole("region", {name:"Plate proposal"})).toContainText("Rev C");
    for (const [action, note] of [["Record verification", "Matched pin locations and through diameters."],
      ["Approve revision", "Machine from stock AL-160."]]) {
      await button(action).click();
      await page.locator("form:has([data-testid=issue-transition-confirm-btn]) textarea").fill(note);
      await confirm.click();
      await expect(confirm).toBeHidden();
    }
    await expect(page.getByRole("region", {name:"Engineering review"})).toContainText("Revision approved");
    await shot("approval");
    await button("Return to quote").click();
    await button("Create order").click();
    const created = page.waitForResponse(res => res.url().endsWith("/award"));
    await button("Create sales and work orders").click();
    const response = await created;
    const body = await response.json();
    expect(response.ok(), JSON.stringify(body.error)).toBe(true);
    const order = body.data.sales_order_record;
    const work = body.data.work_order;
    const configuration = order.lines[0].configuration_json;
    expect(configuration.study.evidence.plate).toEqual(proposed);
    expect(configuration.study).not.toHaveProperty("machineTime");
    expect(configuration.machine_time).toEqual({setupMinutes:"24", cycleMinutes:"2", hourlyRate:"60.00", fixedCost:"0.00"});
    expect(configuration.additional_batch_cost).toBe("48.00");
    expect(order.lines[0].item_id).not.toBe("MOTOR-160");
    await button("Open approved plate").click();
    const sheet = page.getByRole("article");
    await expect(sheet).toContainText(work.id);
    await expect(sheet).toContainText("Approved by");
    await expect(sheet).toContainText("12 plates");
    await expect(sheet).not.toContainText("RANCH-788");
    await expect(sheet).not.toContainText("Internal fixture");
    await shot("shop");
    const fromShop = await download("Design file");
    expect(await drawing(fromShop)).toEqual(proposed);
    await fromShop.saveAs(info.outputPath("Motor-mount-C.plate.json"));
    await page.evaluate(() => { window.print = () => {}; });
    await button("Print").click();
    await expect(page.locator(".plate-print")).toBeAttached();
    await page.pdf({ path:info.outputPath("shop.pdf"), format:"Letter", margin:{top:"0.4in",bottom:"0.4in",left:"0.5in",right:"0.5in"} });
    await page.evaluate(() => window.dispatchEvent(new Event("afterprint")));
    await page.keyboard.press("Escape");
    const build = page.getByRole("region", {name:"Build for this order"});
    await expect(build).toBeVisible();
    await build.getByRole("button", {name:/^Complete /}).click();
    await expect(build).toContainText("12 units built");
    const released = await server.apiFetch<{data: ItemRecord}>(api + "master/items/" + assembly.id);
    expect(released.data.revision).toBe("A");
    await shot("built");
    await page.getByTestId("so-quote-again").click();
    await expect(field("Setup min")).toHaveValue("24");
    await expect(field("Min per unit")).toHaveValue("2");
    await expect(field("Rate $/hr")).toHaveValue("60.00");
    await page.getByTestId("quote-qty-0").fill("8");
    await expect(page.getByTestId("quote-price-0")).toHaveValue("21.43");
    await expect(page.locator(".sq-margin")).toContainText("40 min for 8");
    await shot("repeat");
    await page.getByTestId("save-standard-quote-btn").click();
    await expect(page.locator(".sq-paper")).toContainText("$171.44");
    await expect(page.locator(".sq-paper")).not.toContainText(/Internal fixture|machine time/i);
    await expect(button("Send for verification")).toBeVisible();
  } finally {
    await server.stop();
  }
});

test("a pump flange drawing adds the four rotated bolt holes and leaves the shaft opening alone", async ({page}, info) => {
  const server = await startLiveBomcadServer();
  try {
    await server.apiFetch("/tenants/seed-sample", { method: "POST", body: { sample: "hardware_d2c", slug: "assembly" } });
    await server.authenticatePage(page, "#assembly/engineering/parts");
    await page.goto(server.url + "/?tenant=assembly#engineering/parts?tab=plate");
    const plate = page.getByRole("dialog", { name: "Mounting plate" });
    const button = (name: string) => plate.getByRole("button", { name, exact: true });
    const field = (name: string) => plate.getByLabel(name, { exact: true });
    const download = async (label: string) => {
      const task = page.waitForEvent("download");
      await button(label).click();
      return task;
    };
    await button("Bolt pattern").click();
    await field("Pitch circle diameter").fill("0");
    await field("Angle").focus();
    await expect(field("Pitch circle diameter")).toHaveAttribute("aria-invalid", "true");
    await expect(button("Use pattern")).toBeDisabled();
    await field("Pitch circle diameter").fill("42");
    await expect(button("Use pattern")).toBeDisabled();
    await field("Pitch circle diameter").fill("70");
    await field("Angle").fill("0");
    await button("Use pattern").click();
    await expect(field("H6 X")).toHaveValue("115");
    await button("Undo plate edit").click();
    await button("Bolt pattern").click();
    await field("Choose mating drawing").setInputFiles(path.resolve("../../docs/mounting-plate/Pump-flange.dxf"));
    await expect(plate).toContainText("Pump-flange.dxf");
    await expect(button("Use pattern")).toBeDisabled();
    await field("Angle").fill("90");
    await field("Pin diameter").fill("5");
    const drill = field("Add holes at missing centers");
    await drill.uncheck();
    await expect(button("Use pattern")).toBeDisabled();
    await expect(plate).toContainText("needs a matching hole");
    await drill.check();
    await expect(plate).toContainText("0.25 mm");
    await page.screenshot({ path: info.outputPath("flange.png") });
    await button("Use pattern").click();
    await field("Rev").fill("B");
    const file = await download("Save design");
    const adapter = await drawing(file);
    expect(adapter.holes).toHaveLength(9);
    expect(adapter.holes[4]).toEqual({ id: "H5", diameter: 36, x: 80, y: 50 });
    expect(adapter.holes.slice(5).map(h => [h.x, h.y, h.diameter])).toEqual([
      [98, 25, 5.5], [98, 75, 5.5], [62, 75, 5.5], [62, 25, 5.5],
    ]);
    expect(adapter.fixture?.pins).toHaveLength(8);
    await file.saveAs(info.outputPath("Adapter-B.plate.json"));
    const step = await download("STEP");
    await verifySolid(await fs.readFile(await step.path()), adapter);
    await step.saveAs(info.outputPath("Adapter-B.step"));
    await (await download("DXF")).saveAs(info.outputPath("Adapter-B.dxf"));
  } finally {
    await server.stop();
  }
});
