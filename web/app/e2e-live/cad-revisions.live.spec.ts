import { expect, test, type Page, type TestInfo } from "@playwright/test";
import { readFileSync } from "node:fs";
import { startLiveBomcadServer } from "./helpers/liveServer";

const source = readFileSync("../../examples/bracket/bracket.step", "utf8");
const modelFile = (name: string, text: string) => ({ name, mimeType: "model/step", buffer: Buffer.from(text) });
const earlier = modelFile("Motor bracket A.step", source);
const later = modelFile("Motor bracket B.step", readFileSync("../../examples/bracket/bracket-b.step", "utf8"));

async function saveReport(page: Page) {
  const downloading = page.waitForEvent("download");
  await page.getByRole("button", { name: "Save report" }).click();
  return readFileSync(await (await downloading).path(), "utf8");
}

async function compareFiles(page: Page, info: TestInfo) {
  const dialog = page.getByRole("dialog", { name: "Compare revisions" });
  await expect(dialog).toBeVisible();
  const sent: string[] = [];
  page.on("request", request => {
    if (request.method() === "POST" && (request.url().includes("/files") || (request.postDataBuffer()?.length ?? 0) > 200_000))
      sent.push(request.url());
  });
  await dialog.getByLabel("Earlier model file").setInputFiles([earlier, later]);
  await expect(dialog).toContainText("Z −1.5 mm");
  await expect(dialog).toContainText("X +14 mm");
  await expect(dialog).toContainText("1 mm gap");
  await expect(dialog).toContainText("150 mm³ overlap");
  await expect(dialog.locator("canvas").first()).toBeVisible();
  await page.screenshot({ path: info.outputPath("comparison.png") });
  await dialog.getByRole("button", { name: "Check possible contacts (2)" }).click();
  await expect(dialog).toContainText("2 of 2 checked");
  await expect(dialog.locator(".revision-contacts")).toContainText("11.15 mm gap → 14.458 mm gap");
  await page.screenshot({ path: info.outputPath("contacts.png") });
  await dialog.getByRole("button", { name: "Hide checks" }).click();
  await dialog.getByRole("button", { name: "Isolate pair" }).click();
  await page.screenshot({ path: info.outputPath("isolated.png") });
  await dialog.getByRole("button", { name: "Earlier", exact: true }).click();
  await expect(dialog.getByRole("button", { name: "Earlier", exact: true })).toHaveAttribute("aria-pressed", "true");
  await dialog.getByRole("button", { name: "Later", exact: true }).click();
  await dialog.getByRole("button", { name: "Whole model" }).click();
  await dialog.getByRole("button", { name: "Overlay" }).click();
  await dialog.getByRole("button", { name: /cover.*Surface change/i }).click();
  await expect(dialog).toContainText("2,625 mm³ added");
  const report = await saveReport(page);
  expect(report).toContain("1 mm gap → 150 mm³ overlap");
  expect(report).toContain("Fit · carriage / motor");
  expect(report).toContain("Fit · cover / bracket");
  expect(report).toContain("2,625 mm³ added");
  await page.screenshot({ path: info.outputPath("surface.png") });
  await dialog.getByRole("button", { name: "10 paired by name" }).click();
  const match = dialog.getByLabel(/Later match for .*carriage/);
  await expect(match).toHaveAccessibleName(/carriage.*\([^)]*, [^)]*, [^)]*\)/);
  await match.selectOption("-1");
  await expect(dialog.getByRole("button", { name: "Save report" })).toBeDisabled();
  await dialog.getByRole("button", { name: "Compare these pairs" }).click();
  await expect(dialog).toContainText("2 unpaired");
  expect(await saveReport(page)).not.toContain("150 mm³ overlap");
  await dialog.getByRole("button", { name: /Match solids/ }).click();
  await dialog.getByRole("button", { name: "Reset matches" }).click();
  await dialog.getByRole("button", { name: "Compare these pairs" }).click();
  await dialog.getByRole("button", { name: /carriage.*Moved/i }).click();
  await dialog.getByRole("button", { name: "Swap revisions" }).click();
  await expect(dialog).toContainText("Z +1.5 mm");
  await expect(dialog).toContainText("X −14 mm");
  const reverse = await saveReport(page);
  expect(reverse).toContain("150 mm³ overlap → 1 mm gap");
  expect(reverse).not.toContain("Fit · cover / bracket");
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(dialog.locator("canvas").first()).toBeVisible();
  await page.screenshot({ path: info.outputPath("phone.png") });
  expect(sent).toEqual([]);
}

test("inspect private STEP revisions, the original frame and a changed fit on the installed server", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ webDir: process.env.BOMCAD_TEST_WEB });
  try {
    await server.createTenant({ slug: "factory", company_code: "US01", legal_name: "Motor works", business_profile: "hardware_d2c" });
    await server.authenticatePage(page, "#factory/engineering/parts");
    await page.goto(server.url + "/?tenant=factory#engineering/parts?tab=compare");
    await compareFiles(page, info);
  } finally {
    await server.stop();
  }
});

test("compare a private part against a specific vault file, confirm STL units and save evidence locally", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ webDir: process.env.BOMCAD_TEST_WEB });
  try {
    await server.createTenant({ slug: "factory", company_code: "US01", legal_name: "Motor works", business_profile: "hardware_d2c" });
    const input = readFileSync("../../examples/bracket/stl/carriage.stl");
    const file = await server.apiFetch<{ file_id: string }>("/tenants/factory/files", {
      method: "POST", body: {
        company: "US01", filename: "Carriage-A.stl", mime_type: "model/stl",
        content_base64: input.toString("base64"),
      },
    });
    await server.authenticatePage(page, "#factory/engineering/parts");
    await page.getByRole("button", { name: "Compare revisions" }).click();
    const dialog = page.getByRole("dialog", { name: "Compare revisions" });
    await dialog.getByLabel("Earlier vault model").selectOption(file.file_id);
    const changed = Buffer.from(input);
    // Shift every triangle's vertices 4 mm along X. Convert the exported coordinates to inches.
    for (let t = 0; t < input.readUInt32LE(80); t++) {
      for (let v = 0; v < 9; v++) {
        const offset = 84 + 50 * t + 12 + v * 4;
        const mm = input.readFloatLE(offset) + (v % 3 === 0 ? 4 : 0);
        changed.writeFloatLE(mm / 25.4, offset);
      }
    }
    await dialog.getByLabel("Later model file").setInputFiles({ name: "Carriage-B.stl", mimeType: "model/stl", buffer: changed });
    await expect(dialog).toContainText("Choose the units");
    await expect(dialog.getByRole("button", { name: "Save report" })).toHaveCount(0);
    await dialog.getByLabel("Earlier file units").selectOption("mm");
    await dialog.getByLabel("Later file units").selectOption("in");
    await expect(dialog).toContainText("X +4 mm");
    await expect(dialog.locator("canvas").first()).toBeVisible();
    await page.screenshot({ path: info.outputPath("vault.png") });
    const report = await saveReport(page);
    expect(report).not.toContain("bomcad-cad-");
    expect(report).toContain("Carriage-A.stl");
    expect(report).toContain("Carriage-B.stl");
    expect(report).toContain("X +4 mm");
    await dialog.getByRole("button", { name: "Close", exact: true }).click();
    await expect(page).toHaveURL(/#engineering\/parts$/);
  } finally {
    await server.stop();
  }
});
