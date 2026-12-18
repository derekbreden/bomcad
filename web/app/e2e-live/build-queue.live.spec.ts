import { test, expect } from "@playwright/test";
import fs from "node:fs/promises";
import { startLiveBomcadServer } from "./helpers/liveServer";
import { formatShortDate, todayIsoDate } from "../src/lib/format";
import type { PurchaseOrderRecord } from "../src/types/domain";

test("a repair competes with the monitor order for the last three circuit boards", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  const button = (name: string) => page.getByRole("button", { name, exact: true });
  const field = (name: string) => page.getByLabel(name, { exact: true });
  const status = page.locator(".queue-job ~ .queue-answer strong");
  const shot = (name: string) => page.screenshot({ path: info.outputPath(name + ".png") });
  try {
    await server.apiFetch("/tenants/seed-sample", { method: "POST", body: { sample: "hardware_d2c", slug: "telemetry" } });
    const stocks = async () => (await server.apiFetch<{ parts: unknown[] }>("/tenants/telemetry/ops/multi-plant-stock?company=SP01")).parts;
    const before = await stocks();
    expect(before.length).toBeGreaterThan(0);
    await server.authenticatePage(page, "#tenants/telemetry/engineering/materials");
    await button("Plan several builds").click();
    await field("Job 1").fill("Oak Valley");
    await field("Assembly 1").selectOption("BOM-SP-UNIT-01");
    await field("Units 1").fill("3");
    await button("Add job").click();
    await field("Job 2").fill("Emergency repair");
    await field("Assembly 2").selectOption("BOM-SP-CORE-01");
    await field("Units 2").fill("2");
    await expect(status).toHaveText(["3 of 3 can start", "0 of 2 can start"]);
    await shot("stock");
    await button("Move Emergency repair up").click();
    await expect(status).toHaveText(["2 of 2 can start", "1 of 3 can start"]);
    await expect(page.locator(".build-queue")).toContainText("$57.00");
    const downloaded = page.waitForEvent("download");
    await button("Supplier CSV").click();
    const saved = info.outputPath("parts.csv");
    await (await downloaded).saveAs(saved);
    const csv = await fs.readFile(saved, "utf8");
    expect(csv).toContain("SP-PCBA-01,LoRaWAN Mainboard Rev B,2,ea,,");
    expect(csv).not.toMatch(/Oak Valley|repair|57\.00|28\.50/);
    const orders = async () => (await server.apiFetch<{ items: { data: PurchaseOrderRecord }[] }>(
      "/tenants/telemetry/master/purchase-orders")).items.map(r => r.data);
    const original = await orders();
    const replies = page.locator(".supplier-bids");
    await replies.locator("summary").click();
    const bids = replies.locator(".supplier-bid");
    const offer = async (index: number, vendor: string, price: string, days: number) => {
      await button("Add supplier").click();
      await field("Supplier " + (index + 1)).selectOption(vendor);
      await bids.nth(index).locator("input[type=file]").setInputFiles({
        name: vendor + ".csv", mimeType: "text/csv",
        buffer: Buffer.from(csv.replace(",2,ea,,", ",2,ea," + price + "," + todayIsoDate(days))),
      });
    };
    await offer(0, "V-MOLD", "27.00", 17);
    await offer(1, "V-CIRCUIT", "29.00", 6);
    await expect(replies).toContainText("Lowest on time at $58.00 · $4.00 more than the late offer");
    await field("Needed by").fill(todayIsoDate(18));
    await expect(replies).toContainText("Lowest on time at $54.00");
    await field("Needed by").fill(todayIsoDate(14));
    await expect(replies).toContainText("$4.00 more");
    await replies.screenshot({ path: info.outputPath("compare.png") });
    await bids.nth(1).getByText("Review draft PO").click();
    const drawer = page.getByTestId("new-po-modal");
    await expect(drawer.getByLabel("Supplier", { exact: true })).toHaveValue("Pacific PCBA Foundry LLC");
    await expect(drawer.getByLabel("Needed By")).toHaveValue(todayIsoDate(14));
    await expect(drawer.getByLabel("Supplier Promise Date")).toHaveValue(todayIsoDate(6));
    await shot("draft");
    expect(await orders()).toEqual(original);
    await drawer.getByRole("button", { name: "Create Draft PO" }).click();
    await expect(replies).toContainText("Saved draft");
    const placed = (await orders()).filter(o => !original.some(p => p.id === o.id));
    expect(placed).toHaveLength(1);
    expect(placed[0]).toMatchObject({ vendor_id: "V-CIRCUIT", company: "SP01",
      status: "draft", currency: "USD", expected_date: todayIsoDate(6), required_date: todayIsoDate(14),
      lines: [{ item_id: "SP-PCBA-01", qty_ordered: "2", unit: "ea", required_date: todayIsoDate(14),
        vendor_promise_date: todayIsoDate(6) }] });
    expect(Number(placed[0].lines[0].unit_cost)).toBe(29);
    await page.setViewportSize({ width: 390, height: 844 });
    await page.reload();
    await expect(replies).toContainText(placed[0].id);
    await expect(button("Review draft PO")).toHaveCount(0);
    expect(await replies.evaluate(n => n.scrollWidth - n.clientWidth)).toBeLessThanOrEqual(1);
    await replies.screenshot({ path: info.outputPath("chosen.png") });
    await replies.locator("summary").click();
    await field("Job 1").scrollIntoViewIfNeeded();
    await shot("rush");
    await button("Try receipt").click();
    await expect(replies).toHaveCount(0);
    await expect(status).toHaveText(["2 of 2 can start", "3 of 3 can start"]);
    await expect(button("Print pick list")).toBeDisabled();
    await shot("receipt");
    await page.reload();
    await expect(status).toHaveText(["2 of 2 can start", "1 of 3 can start"]);
    await field("Allow partial builds").uncheck();
    await expect(status).toHaveText(["2 of 2 can start", "0 of 3 can start"]);
    await shot("together");
    await page.evaluate(() => {
      const append = document.body.appendChild.bind(document.body);
      document.body.appendChild = node => {
        const result = append(node);
        if (node instanceof HTMLIFrameElement && node.contentWindow) {
          node.contentWindow.print = () => { document.body.dataset.pickList = node.contentDocument?.body.innerText; };
        }
        return result;
      };
    });
    await button("Print pick list").click();
    const pick = await page.locator("body").getAttribute("data-pick-list");
    expect(pick).toContain("Pick 2 ea SP-PCBA-01");
    expect(pick).toContain("Waiting for parts");
    expect(pick).not.toContain("Pick 3 ea");
    expect(await stocks()).toEqual(before);
    await button("Open in Purchasing").click();
    const row = page.getByTestId("po-row-" + placed[0].id);
    await expect(row).toHaveClass(/selected/);
    await expect(row).toContainText("Draft");
    await expect(row).toContainText("Needed " + formatShortDate(todayIsoDate(14)));
    await expect(row).toContainText("Expected " + formatShortDate(todayIsoDate(6)));
    await expect(row).not.toContainText("Promised");
    await row.scrollIntoViewIfNeeded();
    await shot("purchasing");
  } finally {
    await server.stop();
  }
});
