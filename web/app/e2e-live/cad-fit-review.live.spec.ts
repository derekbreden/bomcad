import { expect, test } from "@playwright/test";
import { readFileSync } from "node:fs";
import type { IssueDetail } from "../src/api/issuesClient";
import { fitReview, fitSignatures, fitVerified } from "../src/areas/issues/fitReview";
import { startLiveBomcadServer } from "./helpers/liveServer";

const model = (revision: string) => ({
  name: "Carriage " + revision + ".step", mimeType: "model/step",
  buffer: readFileSync("../../examples/bracket/bracket" + (revision === "A" ? "" : "-" + revision.toLowerCase()) + ".step"),
});

test("file a failed fit from private STEP files and verify a corrected revision against the exact same pair", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ webDir: process.env.BOMCAD_TEST_WEB });
  try {
    await server.createTenant({ slug: "factory", company_code: "US01", legal_name: "Motor works", business_profile: "hardware_d2c" });
    await server.authenticatePage(page, "#factory/engineering/parts");
    await page.goto(server.url + "/?tenant=factory#engineering/parts?tab=compare");
    const sent: string[] = [];
    page.on("request", request => {
      const data = request.postDataBuffer();
      if (data && (request.url().includes("/files") || data.length > 30_000 || data.includes("ISO-10303-21"))) sent.push(request.url());
    });
    const drawer = page.getByTestId("issue-detail-drawer");
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    const files = page.getByLabel("Earlier model file");
    const saved = () => server.apiFetch<IssueDetail>("/tenants/factory/issues/ENG-1");
    await files.setInputFiles([model("A"), model("B")]);
    await expect(page.getByText("150 mm³ overlap", { exact: true })).toBeVisible();
    await button("Request fit review").click();
    await expect(page.getByLabel("Minimum clearance (mm)")).toHaveValue("1");
    await page.getByLabel("Note for the reviewer").fill("Keep the new cover. Check the travel over the plate.");
    await button("Create review ticket").click();
    await expect(drawer).toContainText("Carriage B.step");
    await expect(drawer).toContainText("150 mm³ overlap");
    await expect(drawer).not.toContainText("Approve one order");
    await page.screenshot({ path: info.outputPath("failed-fit.png") });
    const original = (await saved()).issue;
    const review = fitReview(original)!;
    expect(review.later.part.name).toBe("carriage");
    expect(review.later.neighbor.name).toBe("base_plate");
    expect(review.later.intersection_volume_mm3).toBeCloseTo(150);
    expect(review.later.digest).toMatch(/^[a-f0-9]{64}$/);
    expect(original.assignee_id).toBeTruthy();
    await button("Check a correction").click();
    await files.setInputFiles([model("A"), model("C")]);
    await expect(page.getByText(/earlier model does not match/i)).toBeVisible();
    await expect(button("Record verification")).toHaveCount(0);
    const short = model("C");
    short.buffer = Buffer.from(short.buffer.toString().replace("(14.,0.,0.5)", "(14.,0.,-0.5)"));
    await files.setInputFiles([model("B"), short]);
    await expect(page.getByText(/new revision must clear/i)).toBeVisible();
    await expect(button("Record verification")).toHaveCount(0);
    await page.getByLabel("Later model file").setInputFiles(model("C"));
    await expect(page.getByLabel("Verification note")).toBeVisible();
    await page.getByRole("button", { name: /motor.*Same mesh/ }).click();
    await expect(button("Record verification")).toHaveCount(0);
    await button("Return to ticket pair").click();
    await expect(page.getByText(/Meets clearance · 1.5 mm gap/)).toBeVisible();
    await page.getByLabel("Verification note").fill("The carriage now clears the plate through the reviewed section.");
    await page.screenshot({ path: info.outputPath("corrected-fit.png") });
    await button("Record verification").click();
    await expect(drawer).toContainText("Verified correction");
    await expect(drawer).toContainText("Carriage C.step");
    await expect(drawer).not.toContainText("Approve one order");
    await button("Approve revision").click();
    await drawer.locator("textarea").first().fill("Release the corrected carriage position.");
    await drawer.getByTestId("issue-transition-confirm-btn").click();
    await expect(drawer).toContainText("Release the corrected carriage position.");
    const approved = (await saved()).issue;
    expect(approved.resolution).toBe("approved");
    expect(fitReview(approved)).toEqual(review);
    expect(fitVerified(approved)?.candidate.clearance_mm).toBeCloseTo(1.5);
    expect(fitSignatures(approved).map(s => s.action)).toEqual(["Record verification", "Approve revision"]);
    await page.reload();
    await expect(drawer).toContainText("Verified correction");
    await page.screenshot({ path: info.outputPath("approved-fit.png") });
    expect(sent).toEqual([]);
  } finally {
    await server.stop();
  }
});
