import { test, expect } from "@playwright/test";
import fs from "node:fs/promises";
import { startLiveBomcadServer } from "./helpers/liveServer";

test("a repair competes with the monitor order for the last three circuit boards", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  const button = (name: string) => page.getByRole("button", { name, exact: true });
  const field = (name: string) => page.getByLabel(name, { exact: true });
  const status = page.locator(".queue-answer strong");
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
    await page.setViewportSize({ width: 390, height: 844 });
    await shot("rush");
    await button("Try receipt").click();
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
  } finally {
    await server.stop();
  }
});
