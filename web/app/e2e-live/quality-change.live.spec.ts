import { expect, test } from "@playwright/test";
import { startLiveBomcadServer, type LiveBomcadServer } from "./helpers/liveServer";

async function startChange(server: LiveBomcadServer) {
  await server.apiFetch("/tenants/seed-sample", {
    method: "POST", body: { sample: "enterprise_mfg", slug: "valves" },
  });
  const { ncr } = await server.apiFetch<{ ncr: { ncr_id: string } }>("/tenants/valves/quality/ncrs", {
    method: "POST",
    body: {
      company: "MH01", part_id: "MHC-VALVE-ASSY", lot_id: "LOT-VLV-2601", affected_qty: "2",
      severity: "major", description: "Oil on two packaged valves",
    },
  });
  const { eco_id } = await server.apiFetch<{ eco_id: string }>(
    `/tenants/valves/quality/ncrs/${ncr.ncr_id}/spawn-eco`,
    { method: "POST", body: { company: "MH01", title: "Keep oil off the packing bench" } },
  );
  return { ncrId: ncr.ncr_id, ecoId: eco_id, route: `#tenants/valves/engineering/eco/${eco_id}` };
}

test("link the report’s corrective action before review and follow the link in either direction", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ ownerDisplayName: "Kelly Chen" });
  try {
    const { ncrId, ecoId, route } = await startChange(server);
    const { capa } = await server.apiFetch<{ capa: { capa_id: string } }>("/tenants/valves/quality/capas", {
      method: "POST", body: {
        company: "MH01", ncr_id: ncrId, root_cause: "Packing shares a bench with the oil test.",
        corrective_action: "Repack both valves at the clean bench.",
      },
    });
    await server.authenticatePage(page, route);
    const needs = page.getByTestId("eco-approval-needs");
    await expect(needs).toContainText(capa.capa_id);
    await expect(needs.getByRole("button", { name: "Upload file" })).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("matching-capa.png") });
    await page.getByTestId("eco-detail-submit-btn").click();
    const confirmation = page.getByTestId("eco-submit-missing-artifacts-confirm");
    await confirmation.getByRole("button", { name: "Link CAPA" }).click();
    await expect(page.getByTestId("eco-detail-capa-link")).toHaveText(capa.capa_id);
    await expect(page.getByTestId("eco-detail-ncr-link")).toHaveText(ncrId);
    await expect(needs).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("linked-change.png") });
    const [packet] = await Promise.all([
      page.waitForEvent("download"),
      page.getByTestId("eco-detail-download-pdf-btn").click(),
    ]);
    await packet.saveAs(info.outputPath("linked-change.pdf"));
    await page.getByTestId("eco-detail-capa-link").click();
    const action = page.getByTestId(`capa-row-${capa.capa_id}`);
    await expect(action).toHaveAttribute("data-focused", "true");
    await expect(action).toContainText("Repack both valves at the clean bench.");
    await page.screenshot({ path: info.outputPath("corrective-action.png") });
    await action.getByRole("button", { name: ecoId }).click();
    await expect(page.getByTestId("eco-detail-capa-link")).toHaveText(capa.capa_id);
    await expect(needs).toHaveCount(0);
  } finally {
    await server.stop();
  }
});

test("open a corrective action on the phone without losing the draft or its report", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ ownerDisplayName: "Kelly Chen" });
  try {
    const { ncrId, ecoId, route } = await startChange(server);
    await page.setViewportSize({ width: 390, height: 844 });
    await page.context().addCookies([{
      name: server.sessionCookieName, value: server.sessionCookieValue,
      url: server.url, httpOnly: true, sameSite: "Lax",
    }]);
    await page.goto(`${server.url}/${route}`);
    await page.getByRole("button", { name: "New CAPA" }).click();
    const drawer = page.getByTestId("quality-capa-drawer");
    await expect(drawer).toContainText(ecoId);
    await expect(drawer.locator("#capa-ncr")).toHaveValue(ncrId);
    await expect(drawer.locator("#capa-ncr")).toBeDisabled();
    await drawer.getByTestId("capa-root-cause-input").fill("Packing shares a bench with the oil test.");
    await drawer.getByTestId("capa-corrective-desc-0").fill("Repack both valves at the clean bench.");
    await drawer.locator("#capa-ncr").scrollIntoViewIfNeeded();
    expect(await drawer.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
    await page.screenshot({ path: info.outputPath("phone-open-capa.png") });
    await drawer.getByRole("button", { name: "Open and link CAPA" }).click();
    await expect(drawer).toBeHidden();
    await expect(page.getByTestId("eco-detail-capa-link")).toBeVisible();
    await expect(page.getByTestId("eco-detail-ncr-link")).toHaveText(ncrId);
    await expect(page.getByTestId("eco-approval-needs")).toHaveCount(0);
    await page.getByTestId("eco-detail-status").click();
    await expect(page.getByTestId("toast-ok")).toHaveCount(0);
    expect(await page.getByTestId("eco-detail-drawer").evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
    await page.screenshot({ path: info.outputPath("phone-linked.png") });
  } finally {
    await server.stop();
  }
});
