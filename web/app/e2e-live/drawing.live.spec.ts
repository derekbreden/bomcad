import { expect, test } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";

test("inspection markers stay on the drawing through zoom and a narrow screen", async ({ page }, testInfo) => {
  const server = await startLiveBomcadServer({ ownerDisplayName: "Valve inspection" });
  const root = "/tenants/valves";
  try {
    await server.apiFetch("/tenants/seed-sample", {
      method: "POST", body: { sample: "enterprise_mfg", slug: "valves" },
    });
    const { ncr } = await server.apiFetch<{ ncr: { ncr_id: string } }>(`${root}/quality/ncrs`, {
      method: "POST",
      body: {
        company: "MH01", plant: "P100", part_id: "MHC-VALVE-ASSY", severity: "major",
        description: "Valve ports need caps", affected_qty: "2", lot_id: "LOT-VLV-2601",
      },
    });
    await server.apiFetch(`${root}/quality/ncrs/${ncr.ncr_id}/spawn-eco`, {
      method: "POST",
      body: { company: "MH01", part_id: "MHC-VALVE-ASSY", title: "Protect valve ports" },
    });
    await page.context().addCookies([{
      name: server.sessionCookieName, value: server.sessionCookieValue,
      url: server.url, httpOnly: true, sameSite: "Lax",
    }]);
    await page.goto(`${server.url}/#tenants/valves/engineering/eco`);
    await page.locator('[data-testid^="eco-row-"]').first().click();
    await page.locator('[data-testid^="eco-drawing-inspect-"]').first().click();
    const viewer = page.getByTestId("drawing-viewer-modal");
    const sheet = viewer.getByTestId("drawing-balloon-canvas");
    const marker = viewer.getByTestId("drawing-balloon-pin-1");
    const paper = sheet.locator("canvas");
    await expect(paper).toBeVisible();
    await expect(viewer.getByRole("button", { name: "Next page" })).toBeDisabled();

    const inspect = async () => {
      const box = (await paper.boundingBox())!;
      const pin = (await marker.boundingBox())!;
      expect(box.width / box.height).toBeCloseTo(11 / 8.5, 2);
      expect((pin.y + pin.height / 2 - box.y) / box.height).toBeCloseTo(0.216, 2);
      expect((pin.x + pin.width / 2 - box.x) / box.width).toBeCloseTo(0.435, 2);
      return box.width;
    };
    const width = await inspect();
    await viewer.getByRole("button", { name: "Zoom in" }).click();
    await expect.poll(async () => (await inspect()) / width).toBeCloseTo(1.25, 2);
    await viewer.getByRole("button", { name: "Zoom out" }).click();
    await page.setViewportSize({ width: 390, height: 844 });
    await expect.poll(inspect).toBeLessThan(390);
    expect(await viewer.evaluate(el => el.scrollWidth - el.clientWidth)).toBe(0);
    await page.screenshot({ path: testInfo.outputPath("drawing.png") });
  } finally {
    await server.stop();
  }
});
