import { test, expect, type Page } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";

interface Position { part_id: string; on_hand: string }

test("one order runs from quote to payment in an empty company, asking each thing once", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  const button = (name: string, scope: Page | ReturnType<Page["locator"]> = page) =>
    scope.getByRole("button", { name, exact: true });
  const onHand = async (part: string) => (await server.apiFetch<{positions: Position[]}>(
    "/tenants/hollis-machine-works/ledger/stock?company=US01",
  )).positions.reduce((sum, row) => sum + (row.part_id === part ? Number(row.on_hand) : 0), 0);
  const accept = async (po: string) => {
    await page.getByTestId("save-standard-quote-btn").click();
    await button("Record as sent").click();
    await button("I sent this quote").click();
    await button("Record acceptance").click();
    await page.getByLabel("Customer reference or PO").fill(po);
    await button("Customer accepted").click();
    await page.getByRole("button", { name: /Create order/ }).click();
  };
  try {
    await server.authenticatePage(page, undefined, "welcome");
    await button("Price a quote").click();
    await page.getByLabel("Company name").fill("Hollis Machine Works");
    await page.getByLabel("Business type").selectOption({ label: "CNC job shop" });
    await page.getByRole("button", { name: /Create company/ }).click();

    await page.getByText("Blank quote", { exact: true }).click();
    await button("+ New customer").click();
    await page.getByLabel("Customer name").fill("Ridgeline Irrigation");
    await button("Save customer").click();
    await page.getByPlaceholder("Description shown on the quote").fill("Pump adapter");
    await page.getByTestId("quote-qty-0").fill("12");
    await page.getByTestId("quote-price-0").fill("38.50");
    await accept("RI-4471");
    const award = page.getByTestId("award-quote-drawer");
    await button("+ New catalog item", award).click();
    const item = page.getByTestId("quote-add-item");
    await expect(item.getByLabel("Part number")).toHaveValue("PUMP-ADAPTER");
    await item.getByLabel("Item type").selectOption("manufactured");
    await item.getByLabel(/Internal cost/).fill("12.00");
    await button("Save item", item).click();
    await expect(award.getByLabel("Also create a work order")).toBeChecked();
    await page.getByRole("button", { name: "Create sales and work orders" }).click();

    const build = page.getByRole("region", { name: "Build for this order" });
    await expect(build).toContainText("What is one Pump adapter made from?");
    await build.getByLabel("Material").fill("6061 blank");
    await build.getByLabel("Cost each").fill("9.25");
    await build.getByLabel("On hand").fill("8");
    await button("Save materials", build).click();
    await expect(build).toContainText("12 needed · 8 available");
    await expect(build).toContainText("4 short");
    await expect(build).toContainText("$9.25 each");
    await button("Buy 4…", build).click();
    const drawer = page.getByTestId("new-po-modal");
    await expect(drawer.getByLabel("Supplier", { exact: true })).toBeFocused();
    await page.keyboard.type("Miller Metals");
    await expect(drawer.getByLabel("Unit Cost (USD)")).toHaveValue("9.25");
    await expect(drawer.getByRole("button", { name: /^WO-/ })).toBeVisible();
    await page.screenshot({ path: info.outputPath("needs.png") });
    await button("Issue Purchase Order", drawer).click();
    await expect(build).toContainText("4 incoming");
    await expect(build).toContainText("Miller Metals");
    const purchase = await build.getByRole("button", { name: /^PO-/ }).innerText();
    await button("Receive 4", build).click();
    await expect(build).toContainText("Covered");
    expect(await onHand("6061-BLANK")).toBe(12);
    await button("Complete 12 units", build).click();
    await expect(build).toContainText("12 units built");
    expect(await onHand("6061-BLANK")).toBe(0);
    expect(await onHand("PUMP-ADAPTER")).toBe(12);

    await button("Add ship-to").click();
    const address = page.getByTestId("delivery-address");
    await address.getByLabel("Street").fill("410 Canal Rd");
    await address.getByLabel("City").fill("Twin Falls");
    await button("Save address", address).click();
    await expect(page.getByTestId("so-action-ship")).toHaveClass(/btn-primary/);
    await page.getByTestId("so-action-ship").click();
    await page.getByLabel("Lot for line 10").selectOption({ index: 1 });
    await page.getByTestId("ship-so-submit-btn").click();
    const margin = page.getByRole("region", { name: "Order margin" });
    await button("Invoice delivery", margin).click();
    await expect(page.getByTestId("create-invoice-drawer")).toContainText("462.00");
    await page.getByTestId("submit-create-invoice-btn").click();
    await button("Record payment", margin).click();
    await expect(page.getByTestId("record-payment-drawer").getByLabel("Amount Received ($)")).toHaveValue("462.00");
    await page.getByTestId("submit-record-payment-btn").click();
    await expect(margin).toContainText("Settled");
    await expect(page.getByTestId("sales-order-detail-panel")).toContainText("Paid");
    await page.screenshot({ path: info.outputPath("paid.png") });
    const bought = await server.apiFetch<{data: {vendor_id: string; lines: {qty_received: string; unit_cost: string; work_order_id?: string}[]}}>(
      "/tenants/hollis-machine-works/master/purchase-orders/" + encodeURIComponent(purchase),
    );
    expect(bought.data.vendor_id).toBe("V-MILLER-METALS");
    expect(bought.data.lines.map(line => [Number(line.qty_received), Number(line.unit_cost), !!line.work_order_id])).toEqual([[4, 9.25, true]]);

    await page.goto(server.url + "/?tenant=hollis-machine-works#operations/quotes");
    await page.getByText("Blank quote", { exact: true }).click();
    await page.getByTestId("std-quote-customer-select").selectOption({ label: "Ridgeline Irrigation" });
    await page.getByTestId("quote-item-0").selectOption({ label: "PUMP-ADAPTER · Pump adapter" });
    await page.getByTestId("quote-qty-0").fill("12");
    await expect(page.getByTestId("quote-price-0")).toHaveValue("38.50");
    await accept("RI-4502");
    await page.getByRole("button", { name: "Create sales and work orders" }).click();
    await expect(build).toContainText("12 short");
    await expect(build).toContainText("Miller Metals · $9.25 each · $111.00");
    await expect(build.getByLabel("On hand")).toHaveCount(0);
    await expect(page.getByTestId("sales-order-detail-panel")).not.toContainText("Shipping address is missing");
    await page.screenshot({ path: info.outputPath("again.png") });
    await button("Buy 12", build).click();
    await expect(build).toContainText("12 incoming");
    await expect(page.getByTestId("new-po-modal")).toHaveCount(0);
  } finally {
    await server.stop();
  }
});
