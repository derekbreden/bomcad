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

test("a dispatcher can find missing assignments and pick up unfinished work without replacing another crew", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    await server.createTenant({ slug:"creek", legal_name:"Creekside Services", business_profile:"local_service" });
    const today = todayIsoDate();
    const tuesday = dayAfter(weekOf(today), 8);
    const post = (action:string, body:unknown) => server.apiFetch<Visit>("/tenants/creek/books/op/books.service.visits." + action, {
      method:"POST", body,
    });
    const book = (customer:string, location:string, day:string, start:string, crew_id?:string) => post("schedule", {
      source:"job", customer, location, name:"Storefront windows", visit_date:day, start_time:start, price:"85", crew_id,
    });
    await book("Hillside Hardware","15 Clark Road",dayAfter(today,-3),"07:30:00","South");
    await book("Corner Café","12 Orchard Lane",tuesday,"06:30:00","North");
    const library = await book("Birch Library","304 Woodland Avenue",tuesday,"08:30:00");
    await book("Stone Street Market","81 Stone Street",dayAfter(tuesday,1),"09:00:00");
    await server.authenticatePage(page, "#creek/work/jobs?day=" + tuesday);
    await page.setViewportSize({width:390,height:844});
    const button = (name:string) => page.getByRole("button",{name,exact:true});
    const dialog = page.getByRole("dialog");
    await button("Week list · 3 visits").click();
    await expect(dialog).toContainText("Stone Street Market");
    await expect(dialog).toContainText("Unassigned");
    await page.mouse.move(1,1);
    await page.screenshot({path:info.outputPath("next-week.png")});
    await button("Back to calendar").click();
    await button("2 unassigned").click();
    await button("Assign crew").first().click();
    await dialog.getByRole("button", { name: "Enter a different crew" }).click();
    await dialog.getByRole("textbox", { name: "Assigned to" }).fill("East");
    await post("move",{visits:[{visit_id:library.visit_id,revision:1}],from:tuesday,to:tuesday,
      assignment:{crew_id:"Our new crew", start_time:"08:30:00"}});
    await button("Save visit").click();
    await expect(dialog.getByRole("alert")).toContainText("visit changed");
    await expect(dialog.getByRole("alert")).toContainText("Our new crew");
    await page.screenshot({path:info.outputPath("stale.png")});
    await button("Load current visit").click();
    await expect(dialog.getByLabel("Assigned to")).toHaveValue("Our new crew");
    await button("Cancel").click();
    await expect(dialog).not.toContainText("Birch Library");
    await button("Assign crew").click();
    await dialog.getByRole("combobox", { name: "Assigned to" }).selectOption("North");
    await button("Save visit").click();
    await expect(dialog).toContainText("Every scheduled visit this week has a crew.");
    await button("Back to calendar").click();
    await button("Weekly route").click();
    await dialog.getByRole("button",{name:/North/}).click();
    await expect(dialog).toContainText("Stone Street Market");
    await expect(dialog).not.toContainText("Birch Library");
    await page.screenshot({path:info.outputPath("assigned.png")});
    await button("Close").click();
    await button("1 past due").click();
    await expect(dialog).toContainText("Hillside Hardware");
    await button("Move to another day").click();
    await expect(page.getByLabel("Move to")).toHaveValue(today);
    await button("Move 1 visit").click();
    await expect(page.getByLabel("Selected day")).toHaveValue(today);
    await expect(button("1 past due")).toHaveCount(0);
    await book("Fresh Market","48 North Lane",dayAfter(tuesday,1),"06:30:00","North");
    await page.reload();
    await page.getByLabel("Selected day").fill(tuesday);
    await page.getByLabel("Filter by crew").selectOption("North");
    await button("Select scheduled visits").click();
    await expect(page.getByText("Crew already booked")).toBeVisible();
    await expect(button("Move 1 visit")).toBeDisabled();
    await page.locator(".visit-conflict").scrollIntoViewIfNeeded();
    await page.screenshot({path:info.outputPath("rain.png")});
    await page.locator(".visit-conflict .btn").first().click();
    await expect(page.getByLabel("Move to")).toHaveValue(dayAfter(tuesday,2));
    await button("Move 1 visit").click();
    await expect(page.getByLabel("Selected day")).toHaveValue(dayAfter(tuesday,2));
  } finally {
    await server.stop();
  }
});
