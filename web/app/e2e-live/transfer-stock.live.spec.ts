import { writeFile } from "node:fs/promises";
import { expect, test } from "@playwright/test";
import { attachLiveAuditor, startLiveBomcadServer } from "./helpers/liveServer";

test("stock is promised once, from the first possible arrival", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ webDir: process.env.BOMCAD_TEST_WEB });
  try {
    await server.apiFetch("/tenants/seed-sample", {
      method: "POST", body: { sample: "enterprise_mfg", slug: "valves" },
    });
    const path = "/tenants/valves";
    const part = "MHC-SPOOL-01";
    const post = (url: string, body: Record<string, unknown>) => server.apiFetch(path + url, {
      method: "POST", body: { company: "MH01", part_id: part, ...body },
    });
    const check = () => post("/sales/atp", {
      qty_requested: "59", requested_plant: "P100", allow_ctp: false,
    });
    const transfer = (required_date?: string) => post("/ops/transfers/expedite", {
      from_plant_id: "P200", to_plant_id: "P100", qty: "13", required_date,
    });
    const auditor = attachLiveAuditor(page);
    const plan = await server.apiFetch(path + "/mrp/md04?company=MH01&plant=P100&part_id=" + part);
    const before = await check();
    expect(plan.other_plants_availability).toEqual([expect.objectContaining({
      transfer_out_qty: "20", net_available_qty: "0", recommended_expedite_qty: "0",
    })]);
    expect(before).toMatchObject({ promised_qty: "0", local_available: "0", recommended_rescue_sto: null });
    await expect(transfer()).rejects.toThrow(/P200 can send 0/);
    await expect(post("/mrp/planned-orders/PLO-MH-002/convert", { target: "sto", plant: "P100" }))
      .rejects.toThrow(/P200 can send 13/);
    await server.authenticatePage(page, "#valves/operations/planning");
    await page.getByTestId("planning-tab-md04").click();
    await page.locator("#mrp-plant-filter").selectOption("P100");
    await page.getByLabel("Search parts").fill(part);
    const donor = page.getByTestId("md04-sibling-row-" + part + "-P200");
    await expect(donor).toContainText("0 to spare");
    await expect(donor).toContainText("20 for transfers");
    await expect(donor.getByRole("button", { name: /Request/ })).toHaveCount(0);
    await donor.scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("planning.png") });
    const planned = page.getByRole("row").filter({ hasText: "PLO-MH-002" });
    await planned.getByRole("button", { name: "Check stock" }).click();
    const review = page.getByRole("dialog");
    await expect(review.getByRole("alert")).toContainText("P200 can send 13");
    await expect(review.getByRole("button", { name: /Create stock transfer order/ })).toBeDisabled();
    await page.screenshot({ path: info.outputPath("conversion.png") });
    await review.getByRole("button", { name: "Cancel" }).click();
    await server.authenticatePage(page, "#valves/operations/orders");
    await page.getByTestId("sales-tab-atp").click();
    await page.getByTestId("atp-part-select").selectOption(part);
    await page.getByTestId("atp-plant-select").selectOption("P100");
    await page.getByTestId("atp-qty-input").fill("59");
    await page.getByTestId("atp-evaluate-btn").click();
    await expect(page.getByTestId("atp-verdict-banner")).toContainText("0 of 59 covered");
    await expect(page.getByTestId("atp-results-panel")).toContainText("20 for transfers");
    await expect(page.getByTestId("atp-rescue-sto-card")).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("sales.png") });

    await post("/ledger/movements", {
      movement_type: "101", qty: "20", unit: "ea", unit_cost: "92", plant: "P200",
      storage_location: "WH-STG", lot_id: "REPLENISH",
    });
    const stocked = await check();
    expect(stocked).toMatchObject({ promised_qty: "4", shortage_qty: "55" });
    expect(stocked.recommended_rescue_sto).toMatchObject({ from_plant: "P200", qty: "13" });
    await expect(transfer("2000-01-01")).rejects.toThrow(/earliest arrival/);
    await page.getByTestId("atp-evaluate-btn").click();
    await expect(page.getByTestId("atp-verdict-banner")).toContainText("4 of 59 covered");
    await expect(page.locator("#sto-qty-input")).toHaveValue("13");
    await page.screenshot({ path: info.outputPath("replenished.png") });
    const order = await transfer();
    expect(order.sto).toMatchObject({
      due_date: (stocked.recommended_rescue_sto as { estimated_arrival_date: string }).estimated_arrival_date,
    });
    await expect(transfer()).rejects.toThrow(/P200 can send 0/);
    const ordered = await check();
    expect(ordered).toMatchObject({
      promised_qty: "4", recommended_rescue_sto: null,
      scheduled_receipts: [expect.objectContaining({ open_qty: "13", qty: "4" })],
    });
    await page.getByTestId("atp-evaluate-btn").click();
    const incoming = page.getByTestId("atp-scheduled-receipts-table");
    await expect(incoming.getByRole("cell", { name: "13", exact: true })).toBeVisible();
    await expect(incoming.getByRole("cell", { name: "4", exact: true })).toBeVisible();
    await expect(page.getByText("4 free", { exact: true })).toBeVisible();
    await incoming.scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("incoming.png") });
    await post("/ops/transfers/" + order.transfer_id + "/ship", { qty: "13" });
    const shipped = await check();
    expect(shipped).toMatchObject({ promised_qty: "4", recommended_rescue_sto: null });
    await post("/ops/transfers/" + order.transfer_id + "/receive", { qty: "13" });
    const received = await check();
    expect(received).toMatchObject({ promised_qty: "4", local_available: "4" });
    await writeFile(info.outputPath("availability.json"), JSON.stringify(
      { before, stocked, ordered, shipped, received }, null, 2,
    ));
    await auditor.assertClean(page);
  } finally {
    await server.stop();
  }
});
