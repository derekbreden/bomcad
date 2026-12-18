import { readFile } from "node:fs/promises";
import { expect, test } from "@playwright/test";
import { attachLiveAuditor, startLiveBomcadServer } from "./helpers/liveServer";
import type { Visit } from "../src/areas/issues/work";

test("a saved visit photo is available after billing and stays private until included", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const audit = attachLiveAuditor(page);
    const legal_name = "Glassbird Window Cleaning";
    const customer = "Fig & Lime Cafe";
    const address = "24 Leaf St, Rivergate";
    const name = "Front glass, both sides";
    await server.createTenant({ slug: "glassbird", legal_name, business_profile: "local_service" });
    const service = <T>(op: string, body: unknown) => server.apiFetch<T>("/tenants/glassbird/books/op/books.service." + op, { method: "POST", body });
    await service("customers.upsert", {
      customer_id: "FIG", name: customer, payment_terms_days: 30, phone: "402-555-0116",
      billing_address: { street: "9 Ledger Plaza", city: "Rivergate", state: "NE", postal_code: "68508", country_iso2: "US" },
      properties: [
        { property_id: "LEFT", label: "Warehouse", street: "9 East St" },
        { property_id: "CAFE", label: "Storefront", street: "24 Leaf St", city: "Rivergate", gate_code: "9711", notes: "Use the key" },
      ],
    });
    const { visit_id } = await service<Visit>("visits.schedule", {
      source: "job", customer_id: "FIG", property_id: "CAFE", name, price: "78.00",
      visit_date: "2026-12-07", start_time: "06:15:00", crew_id: "Blue crew",
      crew_instructions: "Finish by 7. Ask Liz for side door access.", notes: "Private office note",
    });
    const shared: { text: string; files: string[]; embedded: boolean }[] = [];
    await page.exposeFunction("captureCopy", (value: typeof shared[number]) => shared.push(value));
    await page.addInitScript(() => {
      Object.defineProperty(navigator, "canShare", { value: () => true });
      Object.defineProperty(navigator, "share", { value: async ({ text, files = [] }: ShareData) => {
        const capture = (window as unknown as { captureCopy: (value: unknown) => Promise<void> }).captureCopy;
        await capture({ text, files: files.map(file => file.name), embedded: (await files[0]?.text())?.includes("private-gps") });
      } });
    });
    await server.authenticatePage(page, "#glassbird/work/jobs");
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    const picture = await page.evaluate(() => {
      const canvas = document.createElement("canvas");
      const ctx = canvas.getContext("2d")!;
      ctx.fillStyle = "#80bedb";
      ctx.fillRect(0, 0, 300, 150);
      return canvas.toDataURL().split(",")[1];
    });
    const original = Buffer.concat([Buffer.from(picture, "base64"), Buffer.from("private-gps")]);
    await button("Crew notes & time").click();
    await page.setViewportSize({ width: 390, height: 844 });
    await page.locator("#visit-notes").fill("Liz opened the side door. Broken latch.");
    await page.locator("#visit-mins").fill("36");
    await page.getByLabel("Mileage").fill("4.5");
    await page.locator("form input[type=file]").setInputFiles({ name: "private-camera.png", mimeType: "image/png", buffer: original });
    await button("Save crew details").click();
    await button("View 1 photo").click();
    const gallery = page.getByRole("dialog", { name: "Visit photos" });
    await expect(gallery.getByRole("img")).toBeVisible();
    await expect(gallery.getByRole("checkbox")).toHaveCount(0);
    const download = page.waitForEvent("download");
    await button("Download original").click();
    expect(await readFile(await (await download).path())).toEqual(original);
    await button("Done").click();
    await page.getByLabel("Save attachment as").selectOption("private_photo");
    await page.locator("form input[type=file]").setInputFiles({ name: "latch.png", mimeType: "image/png", buffer: Buffer.from(picture, "base64") });
    await button("Save crew details").click();
    await expect(button("View 2 photos")).toBeVisible();
    await expect(service<{ visit: Visit }[]>("jobs.list", {})).resolves.toMatchObject([
      { visit: { visit_id, photos: [{ kind: "after" }, { kind: "private" }] } },
    ]);
    await page.getByRole("button", { name: /Open job 101/ }).click();
    await button("Complete visit").click();
    await button("Review draft").click();
    await expect(page.getByTestId("job-invoice")).toContainText(address);
    await button("Proof of service · 2 photos").click();
    await gallery.getByLabel("Include photo 1").check();
    await page.emulateMedia({ media: "print" });
    await expect(page.locator(".proof-print")).toBeVisible();
    await expect(page.locator(".service-print:not(.proof-print)")).toBeHidden();
    await page.emulateMedia({ media: "screen" });
    await gallery.getByRole("button", { name: "Close", exact: true }).click();
    await page.getByLabel("Invoice date", { exact: true }).fill("2026-12-15");
    await page.getByRole("button", { name: /Post invoice ·/ }).click();
    await expect(page.getByTestId("properties-inspector")).toContainText("INV-101-001");
    await expect(page.getByText("Service address", { exact: true })).toBeVisible();
    await page.screenshot({ path: info.outputPath("posted.png") });
    const pdf = page.waitForEvent("download");
    await button("Download PDF").click();
    await (await pdf).saveAs(info.outputPath("invoice.pdf"));
    await button("Open job 101").click();
    await button("Proof of service · 2 photos").click();
    await expect(gallery.getByRole("img")).toHaveCount(2);
    await expect(gallery.getByRole("checkbox")).toHaveCount(1);
    const include = gallery.getByLabel("Include photo 1");
    await expect(include).not.toBeChecked();
    await button("Preview customer copy").click();
    const copy = page.getByRole("dialog", { name: "Customer copy" });
    await expect(copy.getByRole("img")).toHaveCount(0);
    await button("Choose photos").click();
    await include.check();
    await page.screenshot({ path: info.outputPath("choose.png") });
    await button("Preview customer copy").click();
    const visible = [legal_name, customer, name, address, "Job 101", "INV-101-001", "Dec 7, 2026", "Blue crew", "6:15 AM", "36 minutes"];
    const excluded = /Private|Liz|latch|9711|side door|Use the key|4\.5|78\.00|Warehouse|9 Ledger|0116|camera/i;
    await expect(copy.getByRole("img")).toHaveCount(1);
    await expect.poll(() => copy.getByRole("img").evaluate(image => (image as HTMLImageElement).naturalWidth)).toBeGreaterThan(0);
    await page.screenshot({ path: info.outputPath("customer.png") });
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await button("Share").click();
    await expect.poll(() => shared.length).toBe(1);
    expect(shared[0].files).toEqual(["job-101-1.jpg"]);
    expect(shared[0].embedded).toBe(false);
    await page.emulateMedia({ media: "print" });
    await expect(page.getByRole("main")).toBeHidden();
    await expect(page.getByRole("img")).toHaveCount(1);
    for (const text of [await page.locator("body").innerText(), shared[0].text]) {
      for (const value of visible) expect(text).toContain(value);
      expect(text).not.toMatch(excluded);
    }
    await page.pdf({ path: info.outputPath("customer.pdf"), format: "Letter" });
    await page.emulateMedia({ media: "screen" });
    await button("Close").click();
    await button("Proof of service · 2 photos").click();
    await expect(include).not.toBeChecked();
    await button("Close").click();
    await button("Crew notes & time").click();
    await button("Routes and profit").click();
    await button("Proof of service · 2 photos").click();
    await expect(gallery.getByRole("img")).toHaveCount(2);
    await expect(include).not.toBeChecked();
    await button("Close").click();
    await button("INV-101-001").click();
    await expect(button("Open job 101")).toBeVisible();
    await audit.assertClean(page);
  } finally {
    await server.stop();
  }
});

test("a rainout names the crew's booked visit and clears the warning as the affected visits change", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    await server.createTenant({ slug: "rain", legal_name: "Glassbird Window Cleaning", business_profile: "local_service" });
    const book = (customer: string, name: string, date: string, crew: string) =>
      server.apiFetch("/tenants/rain/books/op/books.service.visits.schedule", { method: "POST", body: {
        source: "job", customer, name, price: "60", visit_date: date, start_time: "06:15:00", crew_id: crew,
      } });
    await book("Fig & Lime Cafe", "Front glass", "2026-12-14", "Blue crew");
    await book("Vida Salon", "Patio doors", "2026-12-14", "Gold crew");
    await book("Harp Diner", "East windows", "2026-12-16", "Blue crew");
    await server.authenticatePage(page, "#rain/work/jobs");
    await page.setViewportSize({ width: 390, height: 844 });
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    await button("Calendar").click();
    await page.getByLabel("Selected day").fill("2026-12-14");
    await button("Select scheduled visits").click();
    const day = page.getByLabel("Move to", { exact: true });
    const warning = page.getByRole("status").filter({ hasText: "Crew already booked" });
    await day.fill("2026-12-16");
    await expect(warning).toContainText("Harp Diner · 6:15 AM · Blue crew");
    await expect(button("Move 2 visits")).toBeDisabled();
    await page.screenshot({ path: info.outputPath("rain.png") });
    await day.fill("2026-12-17");
    await expect(warning).toHaveCount(0);
    await expect(button("Move 2 visits")).toBeEnabled();
    await day.fill("2026-12-16");
    await expect(warning).toBeVisible();
    await expect(button("Move 2 visits")).toBeDisabled();
    await page.getByLabel("Move Fig & Lime Cafe").uncheck();
    await expect(warning).toHaveCount(0);
    await button("Move 1 visit").click();
    await expect(page.getByLabel("Selected day")).toHaveValue("2026-12-16");
    await expect(page.locator(".visit-shift")).toHaveCount(2);
  } finally {
    await server.stop();
  }
});
