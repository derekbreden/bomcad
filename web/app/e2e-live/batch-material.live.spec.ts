import { test, expect } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";
import type { ItemRecord, WorkOrderRecord } from "../src/types/domain";

for (const quantity of [1, 30]) {
  test(`one set of clamps for ${quantity} units from authoring to delivery`, async ({page}, info) => {
    const server = await startLiveBomcadServer();
    const button = (name: string) => page.getByRole("button", {name, exact: true});
    try {
      await server.apiFetch("/tenants/seed-sample", {
        method: "POST", body: {sample: "hardware_d2c", slug: "telemetry"},
      });
      const api = "/tenants/telemetry/";
      const {data} = await server.apiFetch<{data: ItemRecord}>(api + "master/items/SP-UNIT-01");
      await server.apiFetch(api + "master/items", {method: "POST", body: {
        ...data, id: "MONITOR-SET", sku: "MONITOR-SET", name: "Mounting assembly",
        cad_file: null, cad_part_id: null, revision: "A",
      }});
      await server.authenticatePage(page, "#telemetry/engineering/materials");
      await page.goto(server.url + "/?tenant=telemetry#engineering/materials");
      await button("New BOM").click();
      const editor = page.getByTestId("bom-edit-drawer");
      await page.getByTestId("bom-edit-parent-input").fill("MONITOR-SET");
      await editor.getByLabel("Base Qty").fill("10");
      await editor.getByLabel("Line #10 · Component").fill("SP-ENC-01");
      await editor.getByLabel("Quantity").fill("10");
      await button("Add component").click();
      await editor.getByLabel("Line #20 · Component").fill("SP-CLAMP-01");
      const usage = editor.getByLabel("Usage").last();
      await editor.getByLabel("Scrap %").last().fill("5");
      await expect(usage.locator('option[value="batch"]')).toBeDisabled();
      await editor.getByLabel("Scrap %").last().fill("0");
      await usage.selectOption("batch");
      await expect(editor).toContainText("once per work order, including waste");
      await editor.screenshot({path: info.outputPath("editor.png")});
      await button("Save BOM").click();
      await expect(page.getByTestId("bom-explosion-table")).toContainText("1 ea per batch");
      await button("Preview change").click();
      const study = page.getByRole("dialog", {name: "Preview change"});
      await study.getByLabel("Current component").selectOption({index: 1});
      await button("Increase proposed quantity by one").click();
      await study.getByLabel("Study batch").fill("20");
      await button("Compare batches").click();
      const options = page.getByRole("region", {name: "Batch comparison"});
      for (const [i, count] of ["1", "12", "30"].entries()) {
        await options.getByLabel("Batch option " + (i + 1)).fill(count);
      }
      await options.getByLabel("Target margin (%)").fill("30");
      for (const value of ["$33.75", "$190.50", "$447.00"]) await expect(options).toContainText(value);
      await options.screenshot({path: info.outputPath("comparison.png")});
      await button("Use " + quantity).click();
      await study.getByLabel("Reason for the change").fill("Two clamps to hold the batch in place during curing.");
      await button("Draft quote").click();
      await page.getByTestId("std-quote-customer-select").selectOption("C-RANCH");
      await expect(page.getByTestId("quote-price-0")).toHaveValue(quantity === 1 ? "48.22" : "21.29");
      await page.getByTestId("save-standard-quote-btn").click();
      await expect(page.locator(".sq-review")).toContainText("High Plains Ranch Supply");
      await expect(page.locator(".sq-paper")).not.toContainText("curing");
      await button("Record as sent").click();
      await button("I sent this quote").click();
      await button("Record acceptance").click();
      await page.getByLabel("Customer reference or PO").fill("HPR-834");
      await button("Customer accepted").click();
      await button("Send for verification").click();
      const confirm = page.getByTestId("issue-transition-confirm-btn");
      for (const [action, reason] of [
        ["Record verification", "Verified both clamps on the bench."],
        ["Approve revision", "Approved clamping procedure for one order."],
      ]) {
        await button(action).click();
        await page.locator("form:has([data-testid=issue-transition-confirm-btn]) textarea").fill(reason);
        await confirm.click();
        await expect(confirm).toBeHidden();
      }
      await expect(page.getByRole("region", {name: "Engineering review"})).toContainText("Revision approved");
      await button("Return to quote").click();
      await button("Create order").click();
      const creating = page.waitForResponse(res => res.url().endsWith("/award"));
      await button("Create sales and work orders").click();
      const award = await creating;
      const body = await award.json();
      expect(award.ok(), JSON.stringify(body.error)).toBe(true);
      const [work]: WorkOrderRecord[] = body.data.work_orders;
      expect(work.components?.find(c => c.part_id === "SP-CLAMP-01")).toMatchObject({qty_required: "2", qty_fixed: "2"});
      expect(Number(work.components?.find(c => c.part_id === "SP-ENC-01")?.qty_required)).toBe(quantity);

      const build = page.getByRole("region", {name: "Build for this order"});
      await build.getByRole("button", {name: /^Complete /}).click();
      await expect(build).toContainText(/units? built/);
      await page.screenshot({path: info.outputPath("built.png")});
      type Stock = {positions: {part_id: string; on_hand: string; total_value: string}[]};
      const stock = () => server.apiFetch<Stock>(api + "ledger/stock?company=" + data.company);
      const {positions} = await stock();
      const onHand = (id: string) => positions.reduce((sum, p) => sum + (p.part_id === id ? Number(p.on_hand) : 0), 0);
      expect(onHand("SP-CLAMP-01")).toBe(43);
      expect(onHand("SP-ENC-01")).toBe(40 - quantity);
      expect(onHand(work.item_id)).toBe(quantity);
      expect(Number(positions.find(p => p.part_id === work.item_id)?.total_value)).toBe(14.25 * quantity + 19.50);
      await page.getByTestId("so-action-ship").click();
      await page.getByLabel("Lot for line " + body.data.sales_order_record.lines[0].line_no).selectOption(work.id);
      await page.getByTestId("ship-so-submit-btn").click();
      await expect(page.getByTestId("ship-sales-order-drawer")).toBeHidden();
      expect((await stock()).positions.filter(p => p.part_id === work.item_id && Number(p.on_hand) > 0)).toEqual([]);
    } finally {
      await server.stop();
    }
  });
}
