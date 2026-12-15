import { expect, test } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";

test("a valve needs the three drawing readings and no open quality hold", async ({ page }, testInfo) => {
  const server = await startLiveBomcadServer({ ownerDisplayName: "Inspection sample" });
  const root = "/tenants/valves";
  const wo = "WO-MH-3001";
  try {
    await server.apiFetch("/tenants/seed-sample", {
      method: "POST", body: { sample: "enterprise_mfg", slug: "valves" },
    });
    await page.context().addCookies([{
      name: server.sessionCookieName, value: server.sessionCookieValue,
      url: server.url, httpOnly: true, sameSite: "Lax",
    }]);
    await page.goto(`${server.url}/#tenants/valves/operations/overview`);
    await page.getByTestId("ops-attention-coc-holds").getByRole("button", { name: "Inspect" }).click();
    await expect(page.getByTestId("quality-tab-certs")).toHaveAttribute("aria-selected", "true");
    await expect(page.getByTestId(`wo-cert-packet-btn-${wo}`)).toHaveCount(0);
    await page.getByRole("button", { name: "Measure" }).click();
    const drawer = page.getByTestId("quality-inspection-drawer");
    const record = drawer.getByRole("button", { name: "Record inspection" });
    await expect(record).toBeDisabled();
    await expect(drawer.getByText("Limits 0 to 0.8 µm")).toBeVisible();
    const year = Number((await drawer.getByLabel("Inspection date").inputValue()).slice(0, 4));
    for (const [id, name] of [["CMM", "Coordinate measuring machine"], ["RA", "Profilometer"]]) {
      await drawer.getByRole("button", { name: "Register gauge" }).click();
      const form = page.getByTestId("quality-gauge-drawer");
      await form.getByLabel("Gauge ID").fill(id);
      await form.getByLabel("Instrument Name").fill(name);
      await form.getByLabel("Serial Number").fill(`SN-${id}`);
      await form.getByLabel("Calibrated On").fill(`${year - 1}-05-01`);
      await form.getByLabel("Calibration Due").fill(`${year + 1}-05-01`);
      await form.getByRole("button", { name: "Register Gauge" }).click();
      await expect(form).toBeHidden();
    }
    const features = [
      ["CH-VALVE-LEN", "130.04", "CMM"], ["CH-SPOOL-BORE", "35.99", "CMM"], ["CH-SPOOL-RA", "0.75", "RA"],
    ];
    for (const [id, , gauge] of features) {
      await drawer.getByLabel(`Gauge for ${id}`).selectOption(gauge);
      await expect(drawer.getByLabel(`Reading for ${id}`)).toHaveValue("");
    }
    await expect(record).toBeDisabled();
    await page.screenshot({ path: testInfo.outputPath("inspection.png") });
    await page.setViewportSize({ width: 390, height: 844 });
    await expect.poll(() => drawer.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
    for (const [id, value] of features) await drawer.getByLabel(`Reading for ${id}`).fill(value);
    await drawer.getByLabel("Gauge for CH-SPOOL-RA").scrollIntoViewIfNeeded();
    await page.screenshot({ path: testInfo.outputPath("phone.png") });
    await record.click();
    await expect(drawer).toBeHidden();
    const packet = page.getByTestId(`wo-cert-packet-btn-${wo}`);
    const [response] = await Promise.all([
      page.waitForResponse((r) => r.url().includes(`/work-orders/${wo}/cert-packet.pdf`)),
      packet.click(),
    ]);
    expect(response.status()).toBe(200);
    expect((await response.body()).subarray(0, 5).toString("ascii")).toBe("%PDF-");
    await server.apiFetch(`${root}/quality/ncrs`, {
      method: "POST",
      body: {
        company: "MH01", work_order_id: wo, part_id: "MHC-VALVE-ASSY",
        severity: "major", description: "Damaged thread on outlet port",
      },
    });
    await page.goto(`${server.url}/#tenants/valves/operations/quality`);
    await page.reload();
    await page.getByTestId("quality-tab-certs").click();
    await expect(page.getByRole("button", { name: "Review NCR" })).toBeVisible();
    await expect(packet).toHaveCount(0);
    await page.screenshot({ path: testInfo.outputPath("hold.png") });
  } finally {
    await server.stop();
  }
});
