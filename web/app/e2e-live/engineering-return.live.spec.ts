import { quoteText } from "./helpers/quoteText";
import { test, expect } from "@playwright/test";
import type { SalesOrderRecord } from "../src/types/domain";
import { startLiveBomcadServer } from "./helpers/liveServer";
import type { QuoteStudy } from "../src/areas/engineering/quoteStudy";

interface Offer {
  id: string;
  revision: number;
  sent_by_me: boolean;
  customer_po?: string;
  lifecycle_status: string;
  lines: { unit_price: string; configuration_json: { study: QuoteStudy } }[];
}

interface OfferRevision {
  revision: number;
  customer_po?: string;
  lifecycle_status: string;
}

test("return a failed fit to the salesperson and keep customer acceptance on its own revision", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  const quotes = "/tenants/telemetry/sales/quotes";
  const offers = async () => (await server.apiFetch<{ quotes: Offer[] }>(quotes + "?company=SP01")).quotes;
  const revisions = async (id: string) =>
    (await server.apiFetch<{ revisions: OfferRevision[] }>(quotes + "/" + id + "/revisions?company=SP01")).revisions;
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
    await expect(page).toHaveURL(server.url + "/?tenant=telemetry#operations/quotes/" + original.id);
    const followUp = page.getByRole("region", {name: "Engineering follow-up"});
    for (const value of [original.id, "HPR-834", "Rev B", "ENG-2", "Correction approved", "Rev C · 80 mm centers · 4 mm clear", response]) {
      await expect(followUp).toContainText(value);
    }
    await expect(button("Create order")).toHaveCount(0);
    await page.screenshot({path: info.outputPath("returned.png")});
    await click("Review corrected quote");
    const price = page.getByTestId("quote-price-0");
    expect(Number(await price.inputValue())).toBe(150);
    await price.fill("164.00");
    const terms = page.getByRole("region", {name:"Compare quote terms"});
    for (const value of ["74 mm centers", "80 mm centers", "$3,000.00", "$3,280.00", "HPR-834"]) {
      await expect(terms).toContainText(value);
    }
    await page.screenshot({path: info.outputPath("correction.png")});
    await click("Save corrected draft");
    await expect(button("Record as sent")).toBeVisible();
    await expect(button("Create order")).toHaveCount(0);
    const allAfter = await offers();
    expect(allAfter).toHaveLength(1);
    const revised = allAfter[0];
    expect(revised.id).toBe(original.id);
    expect(revised.revision).toBe(2);
    expect(revised.lifecycle_status).toBe("draft");
    expect(revised.customer_po).toBeUndefined();
    expect(revised.lines[0].configuration_json).toMatchObject({
      study: {ticketId: "ENG-2", toRevision: "C", unitPrice: "164.00"},
    });
    expect(revised.lines[0].configuration_json).not.toHaveProperty("replaces_quote_id");
    const historyBeforeAccept = await revisions(original.id);
    expect(historyBeforeAccept).toHaveLength(2);
    expect(historyBeforeAccept[0]).toMatchObject({ revision: 1, customer_po: "HPR-834", lifecycle_status: "revised" });
    expect(historyBeforeAccept[1]).toMatchObject({ revision: 2, lifecycle_status: "draft" });
    await click("Quotes (1)");
    expect(new URL(page.url()).hash).toBe("#operations/quotes");
    await page.reload();
    await page.getByTestId("quote-row-" + original.id).click();
    await expect(terms).toContainText("Revision 2");
    await expect(terms).toContainText("HPR-834");
    const download = page.waitForEvent("download");
    await click("Download PDF");
    const document = await download;
    expect(document.suggestedFilename()).toContain(original.id);
    expect(document.suggestedFilename()).toContain("revision-2");
    const path = info.outputPath("corrected.pdf");
    await document.saveAs(path);
    const printed = await quoteText(path);
    for (const value of [original.id + " · Revision 2", "High Plains Ranch Supply", "SP-UNIT-01 · Rev C",
      "Monitor with two sealed cores", "20 ea 164.00 3,280.00", "ESTIMATED TOTAL 3,280.00 USD"]) {
      expect(printed).toContain(value);
    }
    expect(printed).not.toMatch(/Rev B|HPR-834|ENG-\d|3,000\.00|2,055\.00|second enclosure/);
    await expect(award(original.id)).rejects.toThrow(/acceptance/);
    await accept("HPR-836");
    await expect(button("Create order")).toBeVisible();
    const saved = await offers();
    expect(saved).toHaveLength(1);
    expect(saved[0]).toMatchObject({ id: original.id, revision: 2, customer_po: "HPR-836", lifecycle_status: "accepted" });
    const finalHistory = await revisions(original.id);
    expect(finalHistory[0]).toMatchObject({ revision: 1, customer_po: "HPR-834", lifecycle_status: "revised" });
    expect(finalHistory[1]).toMatchObject({ revision: 2, customer_po: "HPR-836", lifecycle_status: "accepted" });
    await click("Create order");
    await expect(page.getByLabel("Customer PO Number")).toHaveValue("HPR-836");
    const awarded = page.waitForResponse(r => r.url().endsWith("/quotes/" + original.id + "/award"));
    await click("Create sales and work orders");
    const result = await awarded;
    expect(result.ok()).toBe(true);
    const { sales_order_record: order, work_orders: [job] }: {
      sales_order_record: SalesOrderRecord; work_orders: { id: string; item_id: string; sales_order_id: string; revision: string }[];
    } = (await result.json()).data;
    const [line] = order.lines;
    expect(order.customer_po).toBe("HPR-836");
    expect(line.item_id).not.toBe("SP-UNIT-01");
    expect(Number(line.qty_ordered)).toBe(20);
    expect(Number(line.unit_price)).toBe(164);
    expect(line.configuration_json).toMatchObject({ study: { ticketId: "ENG-2", toRevision: "C" } });
    expect(job).toMatchObject({ item_id: line.item_id, sales_order_id: order.id, revision: "C" });
    await expect(page.getByTestId("sales-order-detail-panel")).toContainText(order.id);
    await page.reload();
    await click("Open approved layout");
    await expect(button("Approved Rev C")).toBeVisible();
    await page.screenshot({path: info.outputPath("build.png")});
    await click("Shop drawing");
    const sheet = page.getByRole("dialog").getByRole("article");
    for (const value of ["Revision C", job.id, "ENG-2", "80 mm centers", "4 mm clear"]) {
      await expect(sheet).toContainText(value);
    }
    await expect(sheet).not.toContainText(/ENG-1|74 mm centers|HPR-|3,280/);
    await page.screenshot({path: info.outputPath("drawing.png")});
  } finally {
    await server.stop();
  }
});
