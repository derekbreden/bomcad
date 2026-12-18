import { expect, type Page, type TestInfo } from "@playwright/test";
import type { SalesOrderRecord } from "../../src/types/domain";
import type { LiveBomcadServer } from "./liveServer";

interface Position {
  part_id: string;
  lot_id?: string;
  on_hand: string;
  total_value: string;
}

export async function exerciseProduction(page: Page, server: LiveBomcadServer, order: SalesOrderRecord, info: TestInfo) {
  const build = page.getByRole("region", { name: "Build for this order" });
  const button = (name: string) => build.getByRole("button", { name, exact: true });
  const ship = page.getByTestId("so-action-ship");
  const ledger = async () => (await server.apiFetch<{positions: Position[]}>(
    "/tenants/telemetry/ledger/stock?company=" + order.company,
  )).positions;
  const quantity = (stock: Position[], part: string) => stock.reduce((sum, row) =>
    sum + (row.part_id === part ? Number(row.on_hand) : 0), 0);
  const sku = order.lines[0].item_id;
  await expect(build).toContainText("40 short");
  await expect(ship).toHaveCount(0);
  const lot = await build.getByRole("button", {name: /^WO-/}).first().innerText();
  await button("Plan 40 × SP-CORE-01").click();
  await expect(build).toContainText("22 short");
  await expect(build).toContainText("15 for safety stock");
  await expect(button("Buy 37")).toBeVisible();
  await button("Change").click();
  const drawer = page.getByTestId("new-po-modal");
  await expect(drawer.getByLabel("Supplier", { exact: true })).toHaveValue("Pacific PCBA Foundry LLC");
  await drawer.getByLabel(/^Unit Cost/).fill("30.00");
  await expect(drawer).toContainText("$1,110.00");
  await page.screenshot({ path: info.outputPath("supply.png") });
  await drawer.getByRole("button", { name: "Issue Purchase Order" }).click();
  await expect(build).toContainText("Pacific PCBA Foundry LLC");
  const purchase = await build.getByRole("button", {name: /^PO-/}).innerText();
  await button("Receive 37").click();
  await button("Release work order").click();
  await button("Complete 40 units").click();
  await expect(button("Complete 20 units")).toBeEnabled();
  await expect(ship).toHaveCount(0);
  const cores = await ledger();
  expect(quantity(cores, "SP-CORE-01")).toBe(40);
  expect(quantity(cores, "SP-PCBA-01")).toBe(15);
  expect(quantity(cores, "SP-ENC-01")).toBe(0);
  await button("Complete 20 units").click();
  await expect(build).toContainText("20 units built");
  await expect(build).toContainText("$1,938.00 materials");
  const movements = await server.apiFetch<{movements: {order_id: string}[]}>(
    "/tenants/telemetry/ledger/movements?company=" + order.company + "&order_id=" + encodeURIComponent(lot) + "&limit=2",
  );
  expect(movements.movements.map(row => row.order_id)).toEqual([lot, lot]);
  await button("Trace material costs").click();
  const costs = build.getByRole("region", {name: "Material costs"});
  await expect(costs).toContainText("−$150.00");
  await expect(costs).toContainText("+$33.00");
  await expect(costs).toContainText("−$117.00");
  const bought = await server.apiFetch<{data: {lines: {qty_received: string; work_order_id?: string}[]}}>(
    "/tenants/telemetry/master/purchase-orders/" + encodeURIComponent(purchase),
  );
  expect(bought.data.lines.map(line => [Number(line.qty_received), line.work_order_id?.startsWith("WO-")])).toEqual([[37, true]]);
  await costs.screenshot({ path: info.outputPath("materials.png") });
  await button("Hide material costs").click();
  const made = await ledger();
  expect(quantity(made, "SP-UNIT-01")).toBe(12);
  expect(quantity(made, "SP-CORE-01")).toBe(0);
  expect(quantity(made, "SP-CLAMP-01")).toBe(25);
  expect(quantity(made, sku)).toBe(20);
  expect(Number(made.find(row => row.part_id === sku && row.lot_id === lot)?.total_value)).toBe(1938);
  await expect(ship).toBeEnabled();
  await page.screenshot({ path: info.outputPath("built.png") });
  await ship.click();
  await page.getByLabel("Lot for line " + order.lines[0].line_no).selectOption(lot);
  const shipping = page.waitForResponse(res => res.url().endsWith("/ship"));
  await page.getByTestId("ship-so-submit-btn").click();
  const response = await shipping;
  expect(response.ok(), JSON.stringify((await response.json()).error)).toBe(true);
  await expect(page.getByTestId("ship-sales-order-drawer")).toBeHidden();
  const shipped = await ledger();
  expect(quantity(shipped, sku)).toBe(0);
  expect(quantity(shipped, "SP-UNIT-01")).toBe(12);
  const { buckets } = await server.apiFetch<{buckets: { account: string; gl_value: string; verified: boolean }[]}>(
    "/tenants/telemetry/ledger/reconcile?company=" + order.company,
  );
  expect(Number(buckets.find(b => b.account === "1310")?.gl_value)).toBe(0);
  expect(buckets.every(b => b.verified)).toBe(true);
  await page.screenshot({ path: info.outputPath("shipped.png") });
}
