import { test, expect } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";
import type { QuoteStudy } from "../src/areas/engineering/quoteStudy";

interface Offer {
  id: string;
  sent_by_me: boolean;
  customer_po?: string;
  lifecycle_status: string;
  lines: { unit_price: string; configuration_json: { study: QuoteStudy; replaces_quote_id?: string } }[];
}

test("return a failed fit to the salesperson and keep customer acceptance on its own revision", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ webDir: process.env.BOMCAD_TEST_WEB });
  const quotes = "/tenants/telemetry/sales/quotes";
  const offers = async () => (await server.apiFetch<{ quotes: Offer[] }>(quotes + "?company=SP01")).quotes;
  const award = (id: string) => server.apiFetch(quotes + "/" + id + "/award", {
    method: "POST", body: { selected_qty: "20", company: "SP01", plant: "SP-US01", create_work_order: true },
  });
  const button = (name: string) => page.getByRole("button", { name, exact: true });
  const click = (name: string) => button(name).click();
  const confirm = page.getByTestId("issue-transition-confirm-btn");
  const record = async (name: string, note: string) => {
    await click(name);
    await page.locator("form:has([data-testid=issue-transition-confirm-btn]) textarea").fill(note);
    await confirm.click();
    await expect(confirm).toBeHidden();
  };
  const accept = async (po: string) => {
    await click("Record as sent");
    await click("I sent this quote");
    await click("Record acceptance");
    const reference = page.getByLabel("Customer reference or PO");
    await expect(reference).toHaveValue("");
    await reference.fill(po);
    await click("Customer accepted");
  };
  try {
    await server.apiFetch("/tenants/seed-sample", {
      method: "POST", body: { sample: "hardware_d2c", slug: "telemetry" },
    });
    await server.authenticatePage(page, "#telemetry/engineering/materials");
    await page.goto(server.url + "/?tenant=telemetry#engineering/materials?tab=change");
    const drawer = page.getByRole("dialog", { name: "Preview change" });
    await drawer.getByLabel("Study batch").fill("20");
    await click("Increase proposed quantity by one");
    await click("Check clearance");
    await drawer.getByLabel("Center spacing (mm)").fill("74");
    await expect(drawer.getByText(/mm³ overlap/)).toBeVisible();
    await click("Close model");
    await drawer.getByLabel("Unit price", {exact: true}).fill("150.00");
    await drawer.getByLabel("Reason for the change").fill("Check the second enclosure.");
    await drawer.getByLabel("Customer description").fill("Monitor with two sealed cores");
    await click("Draft quote");
    await page.getByTestId("std-quote-customer-select").selectOption("C-RANCH");
    await page.getByTestId("save-standard-quote-btn").click();
    await accept("HPR-834");
    await click("Send for verification");
    await expect(button("Return for revision")).toBeVisible();
    await expect(button("Record verification")).toHaveCount(0);
    await page.screenshot({path: info.outputPath("overlap.png")});
    const response = "Move the housings to the clamp holes and recheck the gap.";
    await record("Return for revision", response);
    const [original] = await offers();
    expect(original.customer_po).toBe("HPR-834");
    expect(original.sent_by_me).toBe(true);
    await expect(award(original.id)).rejects.toThrow(/approve.*ENG-1/);
    await click("Revise in BOM");
    await expect(drawer.getByLabel("New revision")).toHaveValue("C");
    await expect(drawer).toContainText(response);
    await expect(button("Send revised proposal")).toHaveCount(0);
    await click("Check clearance");
    await expect(drawer.getByLabel("Center spacing (mm)")).toHaveValue("74");
    await click("Clamp centers");
    await expect(drawer.getByText("4 mm clear", {exact: true})).toBeVisible();
    await click("Close model");
    await click("Send revised proposal");
    await expect(page.getByRole("region", {name: "Engineering review"})).toContainText(response);
    await record("Record verification", "Both housings fit at 80 mm centers.");
    await record("Approve revision", "Clear for twenty.");
    await click("Return to quote");
    await page.reload();
    await expect(button("Create order")).toHaveCount(0);
    await click("Review corrected quote");
    await page.getByTestId("quote-price-0").fill("164.00");
    const terms = page.getByRole("region", {name:"Compare quote terms"});
    for (const value of ["74 mm centers", "80 mm centers", "$3,000.00", "$3,280.00", "HPR-834"]) {
      await expect(terms).toContainText(value);
    }
    await page.screenshot({path: info.outputPath("correction.png")});
    await click("Save corrected draft");
    await expect(button("Record as sent")).toBeVisible();
    await expect(button("Create order")).toHaveCount(0);
    const revised = (await offers()).find(q => q.id !== original.id)!;
    expect(revised.customer_po).toBeUndefined();
    expect(revised.lines[0].configuration_json).toMatchObject({
      replaces_quote_id: original.id, study: {ticketId: "ENG-2", toRevision: "C", unitPrice: "164.00"},
    });
    await expect(award(revised.id)).rejects.toThrow(/acceptance/);
    await accept("HPR-836");
    await expect(button("Create order")).toBeVisible();
    await expect(award(original.id)).rejects.toThrow(/approve.*ENG-1/);
    const saved = await offers();
    expect(saved.find(q => q.id === original.id)).toEqual(original);
    expect(saved.find(q => q.id === revised.id)).toMatchObject({customer_po: "HPR-836", lifecycle_status: "accepted"});
    await click("Create order");
    await expect(page.getByLabel("Customer PO Number")).toHaveValue("HPR-836");
    await click("Create sales and work orders");
    await click("Open approved layout");
    await expect(button("Approved Rev C")).toBeVisible();
    await page.screenshot({path: info.outputPath("build.png")});
  } finally {
    await server.stop();
  }
});
