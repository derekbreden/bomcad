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

test.describe("Evening quality review", () => {
  test.use({ timezoneId: "America/Chicago" });

  test("two shelf valves stay separate from the active job through corrective action and disposition", async ({ page }) => {
    const server = await startLiveBomcadServer({ ownerDisplayName: "Kelly Chen" });
    try {
      await server.apiFetch("/tenants/seed-sample", {
        method: "POST", body: { sample: "enterprise_mfg", slug: "valves" },
      });
      await page.clock.setFixedTime(new Date("2026-12-16T01:13:00Z"));
      await page.context().addCookies([{
        name: server.sessionCookieName, value: server.sessionCookieValue,
        url: server.url, httpOnly: true, sameSite: "Lax",
      }]);
      const field = (id: string) => page.getByTestId(id);
      const submit = async (endpoint: string, button: string) => {
        const [response] = await Promise.all([
          page.waitForResponse((r) => r.url().endsWith(endpoint) && r.request().method() === "POST"),
          field(button).click(),
        ]);
        const body = await response.json();
        expect(response.ok(), JSON.stringify(body.error)).toBe(true);
        return body.data;
      };

      await page.goto(`${server.url}/#tenants/valves/operations/quality`);
      await field("quality-tab-ncrs").click();
      await field("create-ncr-btn").click();
      const hold = field("ncr-wo-input");
      await expect(hold.locator('option[value="WO-MH-3001"]')).toHaveCount(1);
      await expect(hold).toHaveValue("");
      await expect(field("ncr-part-input")).toHaveValue("");
      await field("ncr-part-input").fill("MHC-VALVE-ASSY");
      await field("ncr-lot-input").fill("LOT-VLV-2601");
      await field("ncr-affected-qty-input").fill("2");
      await field("ncr-description-input").fill("Oil on two packaged valves");
      const { ncr } = await submit("/quality/ncrs", "ncr-create-submit-btn");
      expect(ncr).toMatchObject({
        opened_at: "2026-12-15", work_order_id: null, work_order_quality_hold_placed: false,
        quarantined_in_stock_ledger: true,
      });
      await field(`ncr-row-${ncr.ncr_id}`).getByText("Oil on two packaged valves").click();
      await expect(page.getByText("Dec 15, 2026", { exact: true })).toBeVisible();
      await page.getByRole("button", { name: "Open CAPA" }).click();
      await expect(page.locator("#capa-ncr")).toHaveValue(ncr.ncr_id);
      await expect(field("capa-corrective-desc-0")).toHaveValue("");
      await expect(page.locator("#capa-preventive-0-due")).toHaveValue("2026-12-29");
      await field("capa-root-cause-input").fill("Packing shares a bench with the oil test.");
      await field("capa-corrective-desc-0").fill("Repack both valves.");
      await field("capa-preventive-desc-0").fill("Separate the benches.");
      await page.locator("#capa-corrective-0-due").fill("2026-12-17");
      await page.locator("#capa-due").fill("2026-12-22");
      await page.setViewportSize({ width: 390, height: 844 });
      expect(await field("quality-capa-drawer").evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
      const { capa } = await submit("/quality/capas", "capa-create-submit-btn");
      expect(capa.opened_at).toBe("2026-12-15");
      expect(capa.corrective_actions).toMatchObject([
        { description: "Repack both valves.", due_date: "2026-12-17" },
        { description: "Separate the benches.", due_date: "2026-12-22" },
      ]);

      await field(`ncr-disposition-btn-${ncr.ncr_id}`).click();
      await field("mrb-disposition-select").selectOption("rework");
      await field("mrb-rationale-input").fill("Repack and inspect the clean valves.");
      const decision = await submit(`/quality/ncrs/${ncr.ncr_id}/disposition`, "mrb-disposition-submit-btn");
      expect(decision.ncr.disposition.decided_at).toBe("2026-12-15");
      await field("quality-tab-capas").click();
      await field("create-capa-btn").click();
      await expect(page.locator("#capa-ncr")).toHaveValue("");
      await expect(field("capa-corrective-desc-0")).toHaveValue("");
      await expect(field("capa-preventive-desc-0")).toHaveValue("");
    } finally {
      await server.stop();
    }
  });
});
