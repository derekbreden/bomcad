import { expect, test } from "@playwright/test";
import { attachLiveAuditor, startLiveBomcadServer } from "./helpers/liveServer";
import { dayAfter } from "../src/areas/issues/visitDates";
import { weekOf } from "../src/areas/issues/agreements";
import { todayIsoDate } from "../src/lib/format";
import type { Visit } from "../src/areas/issues/work";

test("dispatch keeps an agreement through a rain day and gives each reader a separate schedule", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const audit = attachLiveAuditor(page);
    await server.createTenant({ slug:"river", legal_name:"River Window Cleaning", business_profile:"local_service" });
    const first = dayAfter(weekOf(todayIsoDate()), 8);
    const booking = await server.apiFetch<Visit>("/tenants/river/books/op/books.service.visits.schedule", {
      method:"POST", body:{
        source:"job", customer:"Beech Café", location:"West entrance", name:"Storefront", visit_date:first,
        repeat:{cadence:"weekly",count:12}, start_time:"06:30:00", crew_id:"North",
        crew_instructions:"Kitchen entrance", notes:"Private office reminder", price:"177.31",
      },
    });
    const button = (name:string) => page.getByRole("button",{name,exact:true});
    const dialog = page.getByRole("dialog");
    await server.authenticatePage(page, "#river/work/jobs?tab=recurring&agreement=" + booking.visit_id);
    const rows = page.locator(".season-stop");
    await expect(rows).toHaveCount(12);
    await page.setViewportSize({width:390,height:844});
    await button("Change visits").click();
    await dialog.getByRole("combobox", {name:"Change",exact:true}).selectOption("skip");
    await dialog.getByLabel(/Reason/).fill("Away in Porto");
    await dialog.getByRole("checkbox").nth(2).check();
    await button("Skip 1 visit").click();
    await expect(rows.nth(2)).toContainText("Away in Porto");
    await rows.first().click();
    await button("Calendar").click();
    await page.getByLabel("Filter by crew").selectOption("North");
    await button("Select scheduled visits").click();
    await button("Move 1 visit").click();
    await expect(page.getByLabel("Selected day")).toHaveValue(dayAfter(first,1));
    await button("Weekly route").click();
    await expect(dialog).toContainText("Moved from");
    await dialog.getByLabel("Crew instructions").check();
    await expect(dialog).toContainText("Kitchen entrance");
    await expect(dialog).not.toContainText(/Private office reminder|177\.31|Away in Porto/);
    await button("Close").click();
    await button("Recurring visits").click();
    await page.locator(".work-queue .work-entry").first().click();
    await page.reload();
    await expect(rows.first()).toContainText("Moved from");
    await expect(rows.nth(1)).toContainText("Visit 2 of 12");
    await expect(rows.nth(1)).not.toContainText("Moved");
    await button("Customer copy").click();
    await expect(dialog).toContainText("Skipped");
    await page.emulateMedia({media:"print"});
    const paper = page.locator(".service-print");
    await expect(paper).toHaveCount(1);
    await expect(paper).toContainText("Moved from");
    await expect(paper).not.toContainText(/Private|177\.31|Porto|North|Kitchen/);
    await expect(page.locator(".work-view")).toBeHidden();
    await page.pdf({path:info.outputPath("customer.pdf"),format:"Letter"});
    await audit.assertClean(page);
  } finally {
    await server.stop();
  }
});
