import { test, expect } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";
import { exerciseProduction } from "./helpers/production";
import { todayIsoDate } from "../src/lib/format";
import { dayAfter } from "../src/areas/issues/visitDates";
import type { SalesOrderRecord } from "../src/types/domain";

test("the reviewed batch reaches a new production order without consuming the previous revision", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    await server.apiFetch("/tenants/seed-sample", {
      method: "POST", body: { sample: "hardware_d2c", slug: "telemetry" },
    });
    await server.authenticatePage(page, "#telemetry/engineering/materials");
    await page.goto(server.url + "/?tenant=telemetry#engineering/materials?tab=change");
    const drawer = page.getByRole("dialog", { name: "Preview change" });
    const button = (name: string) => page.getByRole("button", {name, exact: true});
    await drawer.getByLabel("Study batch").fill("50");
    await drawer.getByRole("button", { name: "Increase proposed quantity by one" }).click();
    await button("Compare batches").click();
    const comparison = page.getByRole("region", { name: "Batch comparison" });
    for (const [i, quantity] of ["12", "20", "50"].entries()) {
      await comparison.getByLabel("Batch option " + (i + 1)).fill(quantity);
    }
    await comparison.getByLabel("Fixed cost per batch").fill("345");
    await comparison.getByLabel("Target margin (%)").fill("30");
    await expect(comparison).toContainText("Stock covers 1 unit");
    await expect(comparison).toContainText("9 using safety stock");
    await expect(comparison).toContainText("SP-PCBA-01");
    await expect(comparison).toContainText("Short 22");
    await expect(comparison).toContainText("37 to keep reserve");
    for (const price of ["$187.86", "$171.43", "$156.65"]) await expect(comparison).toContainText(price);
    await comparison.scrollIntoViewIfNeeded();
    await comparison.screenshot({ path: info.outputPath("batches.png") });
    await button("Use 20").click();
    await expect(drawer.getByLabel("Study batch")).toHaveValue("20");
    await button("Check clearance").click();
    await expect(drawer.getByText("4 mm clear", { exact: true })).toBeVisible();
    await button("Close model").click();
    await expect(drawer.getByLabel("Target margin (%)", { exact: true })).toHaveValue("30");
    await drawer.getByLabel("Reason for the change").fill("Check weather seal with two cores.");
    await drawer.getByLabel("Customer description").fill("Ranch monitor with two sealed telemetry cores");
    await expect(drawer.getByLabel("Unit price", {exact: true})).toHaveValue("171.43");
    await button("Draft quote").click();
    await page.getByTestId("std-quote-customer-select").selectOption("C-RANCH");
    const ship = dayAfter(todayIsoDate(), 12);
    await page.getByLabel("Requested ship date", {exact: true}).fill(ship);
    const fixed = page.getByLabel("Other costs for this batch");
    await expect(fixed).toHaveValue("345.00");
    await expect(page.getByTestId("quote-price-0")).toHaveValue("171.43");
    await fixed.fill("0");
    await button("Use $146.79 each for 30% on this build").click();
    await fixed.fill("345");
    await button("Use $171.43 each for 30% on this build").click();
    await expect(page.getByTestId("standard-quote-builder")).toContainText("$3,428.60");
    await page.screenshot({path: info.outputPath("price.png")});
    await page.getByTestId("save-standard-quote-btn").click();
    const review = page.locator(".sq-review");
    await expect(review).toContainText("High Plains Ranch Supply");
    await expect(page.locator(".sq-paper")).not.toContainText("Check weather seal");
    await expect(page.locator(".sq-paper")).not.toContainText("$2,055");
    await expect(page.locator(".sq-paper")).not.toContainText("$345");
    await expect(page.locator(".sq-paper")).not.toContainText("$187.86");
    await button("Record as sent").click();
    await button("I sent this quote").click();
    await button("Record acceptance").click();
    await page.getByLabel("Customer reference or PO").fill("HPR-834");
    await button("Customer accepted").click();
    await expect(review).toContainText("Awaiting engineering");
    await expect(button("Create order")).toHaveCount(0);
    await button("Send for verification").click();
    const confirm = page.getByTestId("issue-transition-confirm-btn");
    for (const [action, reason] of [
      ["Record verification", "Verified both seals and routing on the bench."],
      ["Approve revision", "Release the twenty monitors to production."],
    ]) {
      await button(action).click();
      await page.locator("form:has([data-testid=issue-transition-confirm-btn]) textarea").fill(reason);
      await confirm.click();
      await expect(confirm).toBeHidden();
    }
    await expect(page.getByRole("region", {name: "Engineering review"})).toContainText("Revision approved");
    await page.screenshot({path: info.outputPath("decision.png")});
    await button("Return to quote").click();
    await button("Create order").click();
    await expect(page.getByLabel("Customer PO Number")).toHaveValue("HPR-834");
    const created = page.waitForResponse(res => res.url().endsWith("/award"));
    await button("Create sales and work orders").click();
    const response = await created;
    const body = await response.json();
    expect(response.ok(), JSON.stringify(body.error)).toBe(true);
    const order: SalesOrderRecord = body.data.sales_order_record;
    expect(order.lines[0].item_id).not.toBe("SP-UNIT-01");
    expect(order.lines[0].configuration_json?.additional_batch_cost).toBe("345.00");
    expect(order.lines[0].configuration_json?.study).toMatchObject({ quantity: 20, targetMargin: 30, materialCost: 2055 });
    expect(order.lines[0].configuration_json?.study).not.toHaveProperty("additionalBatchCost");
    expect(order.lines[0].configuration_json?.estimated_unit_cost).toBe("120.000000");
    expect(order.requested_date).toBe(ship);
    expect(order.customer_po).toBe("HPR-834");
    const [build] = body.data.work_orders;
    expect(build).toMatchObject({ item_id: order.lines[0].item_id, sales_order_id: order.id, due_date: ship });
    expect(build.id).toMatch(/^WO-/);
    expect(Number(build.qty_ordered)).toBe(20);
    expect(Number(build.components.find((part: { part_id: string }) => part.part_id === "SP-CORE-01").qty_required)).toBe(40);
    await expect(page.getByTestId("sales-order-detail-panel")).toContainText(order.id);
    const margin = page.getByRole("region", {name:"Order margin"});
    await expect(margin).toContainText("$1,028.60");
    const item = await server.apiFetch<{data: {sku: string; revision: string; standard_unit_cost_6dp: string}}>(
      "/tenants/telemetry/master/items/" + encodeURIComponent(order.lines[0].item_id),
    );
    expect(item.data.sku).toBe(build.item_id);
    expect(item.data.revision).toBe(build.revision);
    expect(Number(item.data.standard_unit_cost_6dp)).toBe(102.75);
    await page.screenshot({path: info.outputPath("order.png")});
    await button("Open approved layout").click();
    await button("Shop drawing").click();
    const sheet = page.getByRole("dialog").getByRole("article");
    await expect(sheet).toContainText("Revision B");
    await expect(sheet).toContainText("ENG-1");
    await expect(sheet).toContainText(build.id);
    await expect(sheet).toContainText("4 mm clear");
    await expect(sheet).toContainText("80 mm centers");
    await expect(sheet).not.toContainText("HPR-834");
    await page.screenshot({path: info.outputPath("shop-drawing.png")});
    await button("Print shop copy").focus();
    await page.keyboard.press("Escape");
    await expect(button("Open approved layout")).toBeVisible();
    await exerciseProduction(page, server, order, info);
    await button("Invoice delivery").click();
    const invoice = page.getByTestId("create-invoice-drawer");
    await expect(invoice).toContainText("3,428.60");
    await page.screenshot({path: info.outputPath("invoice.png")});
    await page.getByTestId("submit-create-invoice-btn").click();
    const invoiceLink = margin.getByRole("button", {name: /^INV-/});
    await expect(invoiceLink).toBeVisible();
    await button("Record cost").click();
    await page.getByLabel("Total cost (USD)").fill("312.50");
    await page.getByLabel("Receipt or reference").fill("Ranch delivery 834");
    await button("Save cost").click();
    await expect(margin).toContainText("$1,178.10");
    await expect(margin).toContainText("$149.50");
    await page.reload();
    await expect(margin).toContainText("$1,178.10");
    await margin.scrollIntoViewIfNeeded();
    await page.screenshot({path: info.outputPath("result.png")});
    const number = await invoiceLink.innerText();
    await invoiceLink.click();
    await expect(page.getByTestId("properties-inspector")).toContainText(number.trim());
    await page.screenshot({path: info.outputPath("books.png")});
  } finally {
    await server.stop();
  }
});
