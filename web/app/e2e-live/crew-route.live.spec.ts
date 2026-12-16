import { expect, test } from "@playwright/test";
import { attachLiveAuditor, startLiveBomcadServer } from "./helpers/liveServer";
import { todayIsoDate } from "../src/lib/format";
import { dayAfter } from "../src/areas/issues/visitDates";
import type { Visit } from "../src/areas/issues/work";

test("dispatch sends only the chosen crew’s remaining visits after a rain move", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const audit = attachLiveAuditor(page);
    await server.createTenant({ slug: "river", legal_name: "River Window Cleaning", business_profile: "local_service" });
    const post = <T>(path: string, body: unknown) => server.apiFetch<T>("/tenants/river/" + path, { method: "POST", body });
    const service = "books/op/books.service.";
    const day = todayIsoDate();
    const rain = dayAfter(day, -1);
    await post(service + "customers.upsert", {
      customer_id: "JUNE", name: "June’s Diner", phone: "402-555-0116",
      billing_address: { street: "90 Accounting Lane", city: "Lincoln", state: "NE", postal_code: "68508", country_iso2: "US" },
      properties: [
        { property_id: "A", label: "Warehouse", street: "1 Warehouse Row", gate_code: "2233" },
        { property_id: "B", label: "Downtown", street: "1840 Elm Street", city: "Lincoln", state: "NE", postal_code: "68508",
          gate_code: "8042", notes: "Kitchen entrance", dog_warning: true },
      ],
    });
    const book = (fields: Record<string, unknown>) => post<Visit>(service + "visits.schedule", {
      source: "job", visit_date: day, price: "177.30", name: "Storefront", crew_id: "North", ...fields,
    });
    const early = await book({ customer_id: "JUNE", property_id: "B", start_time: "06:30:00", visit_date: rain,
      crew_instructions: "Finish before opening", notes: "Private office reminder" });
    await book({ customer: "Otter Press", location: "902 Pine Avenue", name: "Skylights" });
    const held = await book({ customer: "Cedar Lane", start_time: "10:20:00", crew_instructions: "Held instructions", phone: "402-555-0199" });
    await post("issues/projects", { key: "FIELD", name: "Dispatch", company: "US01", workflow_preset: "service" });
    await post("issues", { project_key: "FIELD", title: "Private ticket", initial_links: [
      { kind: "domain_entity", entity_kind: "service_visit", entity_id: held.visit_id, label: held.visit_id },
    ] });
    await book({ customer: "Southgate Clinic", crew_id: "South", crew_instructions: "South entrance" });
    await book({ customer: "Other day", visit_date: dayAfter(day, 1) });
    await book({ customer: "Unassigned shop", crew_id: "" });
    const finished = await book({ customer: "Already done", start_time: "07:30:00" });
    await post(service + "visits.complete", { visit_id: finished.visit_id });

    const copied: string[] = [];
    const shared: ShareData[] = [];
    await page.exposeFunction("captureCopy", (value: string) => copied.push(value));
    await page.exposeFunction("captureShare", (value: ShareData) => shared.push(value));
    await page.addInitScript(() => {
      const browser = window as unknown as { captureCopy: (value: string) => void; captureShare: (value: ShareData) => void };
      Object.defineProperty(navigator, "clipboard", { value: { writeText: browser.captureCopy } });
      Object.defineProperty(navigator, "share", { value: browser.captureShare });
    });
    await server.authenticatePage(page, "#river/work/jobs");
    await page.setViewportSize({ width: 390, height: 844 });
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    await button("Calendar").click();
    const crew = page.getByLabel("Filter by crew");
    await crew.selectOption("North");
    await page.getByLabel("Selected day").fill(rain);
    await button("Select scheduled visits").click();
    await button("Move 1 visit").click();
    await expect(page.getByLabel("Selected day")).toHaveValue(day);
    const excluded = /177\.30|Private|Warehouse|2233|Accounting|Held instructions|0199|Southgate|Other day|Unassigned shop|Already done/;
    const sensitive = /8042|Kitchen entrance|before opening|0116/;
    const paper = page.locator(".crew-paper");
    await expect(paper).toContainText("1840 Elm Street");
    await expect(paper).not.toContainText(sensitive);
    await button("Crew route").click();
    const preview = page.getByRole("dialog");
    await expect(preview).toContainText("2 stops · 1 on hold");
    await button("Copy route").click();
    await expect.poll(() => copied.length).toBe(1);
    expect(copied[0]).toMatch(/North.*6:30 AM.*June’s Diner.*1840 Elm Street.*Dog on the property.*10:20 AM.*On hold.*Cedar Lane.*Time open.*Otter Press/s);
    expect(copied[0]).not.toMatch(excluded);
    expect(copied[0]).not.toMatch(sensitive);

    for (const field of ["Crew instructions", "Gate codes", "Phone numbers"]) await preview.getByLabel(field).check();
    await expect(preview.getByRole("link", { name: "402-555-0116" })).toHaveAttribute("href", "tel:4025550116");
    await page.screenshot({ path: info.outputPath("route.png") });
    await button("Share").click();
    await expect.poll(() => shared.length).toBe(1);
    await button("Copy route").click();
    await expect.poll(() => copied.length).toBe(2);
    expect(shared[0].text).toBe(copied[1]);
    await page.emulateMedia({ media: "print" });
    await expect(paper).toBeVisible();
    await expect(page.locator(".visit-week")).toBeHidden();
    for (const output of [shared[0].text!, await paper.innerText()]) {
      expect(output).toMatch(/Kitchen entrance.*Finish before opening.*8042.*402-555-0116/s);
      expect(output).not.toMatch(excluded);
    }
    await page.pdf({ path: info.outputPath("route.pdf"), format: "Letter" });
    await page.emulateMedia({ media: "screen" });
    await button("Close").click();
    await expect(paper).not.toContainText(sensitive);

    await post(service + "visits.move", { visits: [{visit_id:early.visit_id,revision:2}], from: day, to: day,
      assignment: { crew_id: "South", start_time: "06:30:00" } });
    await button("Crew route").click();
    await expect(preview).toContainText("1 stop · 1 on hold");
    await expect(preview).not.toContainText("June’s Diner");
    await button("Close").click();
    await crew.selectOption("");
    await button("Crew route").click();
    await expect(preview).toHaveAccessibleName("Choose a crew");
    await expect(button("Copy route")).toHaveCount(0);
    await preview.getByRole("button", { name: /South/ }).click();
    await expect(preview).toContainText("June’s Diner");
    await expect(preview).not.toContainText(/Otter Press|Cedar Lane|8042/);
    await preview.getByLabel("Gate codes").check();
    await button("Change crew").click();
    await preview.getByRole("button", { name: /South/ }).click();
    await expect(preview.getByLabel("Gate codes")).not.toBeChecked();
    await audit.assertClean(page);
  } finally {
    await server.stop();
  }
});
