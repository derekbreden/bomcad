import { expect, test } from "@playwright/test";
import { attachLiveAuditor, startLiveBomcadServer } from "./helpers/liveServer";
import { dayAfter } from "../src/areas/issues/visitDates";
import { todayIsoDate } from "../src/lib/format";
import type { Job, Visit } from "../src/areas/issues/work";

test("the office keeps its promise through a no-charge return visit", async ({page}, info) => {
  const server = await startLiveBomcadServer({ownerDisplayName:"Dani Chen"});
  try {
    const audit = attachLiveAuditor(page);
    await server.createTenant({slug:"river", legal_name:"River Window Cleaning", business_profile:"local_service"});
    const post = <T>(path:string,body:unknown) => server.apiFetch<T>("/tenants/river/books/op/books.service." + path, {method:"POST",body});
    const original = await post<Visit>("visits.schedule", {source:"job", customer:"Beech Café", location:"123 High Street",
      name:"Storefront windows", visit_date:dayAfter(todayIsoDate(),-1), start_time:"07:00:00", price:"95", crew_id:"Lake",
      notes:"Private scratch note", crew_instructions:"Original crew note"});
    await post("visits.complete",{visit_id:original.visit_id});
    await server.authenticatePage(page,"#river/work/jobs/" + original.visit_id);
    const button = (name:string) => page.getByRole("button",{name,exact:true});
    const ticket = page.getByTestId("issue-detail-drawer");
    const shot = async (name:string) => {
      const notice = button("Dismiss notification");
      if (await notice.count()) await notice.first().click();
      await page.mouse.move(1,1);
      await page.screenshot({path:info.outputPath(name+".png")});
    };
    await button("Customer callback").click();
    await page.getByLabel("What needs attention?").fill("Streaks on the front door");
    await page.getByLabel("I promised to follow up").check();
    await page.getByLabel("What did you promise?").fill("Call Nina after the crew checks the glass.");
    await button("Create callback").click();
    await expect(ticket).toContainText("Call Nina");
    await expect(ticket).not.toContainText("Private scratch note");
    await button("Schedule return").click();
    const booking = page.getByTestId("schedule-visit");
    await expect(booking).toContainText("No charge");
    await expect(booking).not.toContainText("Private scratch note");
    await expect(booking.getByLabel("Crew instructions")).toHaveValue("");
    await booking.getByLabel("Start time (optional)").fill("11:00");
    await booking.getByLabel("Crew instructions").fill("Polish both sides of the door.");
    await booking.getByRole("button",{name:"Schedule visit"}).click();
    await expect(ticket).toContainText("Return scheduled");
    await expect(button("Record answer")).toHaveCount(0);
    await shot("office");
    await page.reload();
    await expect(ticket).toContainText("Return scheduled");
    await ticket.getByRole("button",{name:"Close", exact:true}).click();
    await page.getByLabel("Follow-up list").selectOption("returns");
    await page.getByLabel("Find a follow-up").fill("Lake");
    const stop = page.locator(".support-row");
    await expect(stop).toContainText("11:00 AM · Lake");
    await expect(stop).toContainText("Call Nina");
    await shot("dispatch");
    await stop.click();
    await page.setViewportSize({width:390,height:844});
    await button("Open return visit").click();
    await expect(page.locator(".work-detail")).toContainText("Polish both sides");
    await expect(page.locator(".work-detail")).not.toContainText(/Call Nina|Private scratch note|Original crew note|95\.00/);
    await shot("crew");
    await button("Complete visit").click();
    await button("Follow up · CARE-1").click();
    await expect(ticket).toContainText("Return completed");
    await expect(ticket).toContainText("Call Nina");
    await shot("promise");
    const record = async (action:string, note:string) => {
      await button(action).click();
      await ticket.locator("textarea").fill(note);
      await page.getByTestId("issue-transition-confirm-btn").click();
    };
    await record("Record answer","Both panes polished, inside and out.");
    await button("Record check-in").click();
    await ticket.locator("textarea").fill("Called Nina to check the glass.");
    await ticket.getByRole("button",{name:"Record check-in"}).click();
    await expect(ticket).toContainText("Waiting for customer");
    await record("Confirm resolution","Nina confirmed that the streaks are gone.");
    await expect(ticket).toContainText("Customer confirmed");
    await shot("confirmed");
    const jobs = await post<Job[]>("jobs.list",{});
    expect(jobs.filter(j => Number(j.total) > 0).map(j => j.visit.visit_id)).toEqual([original.visit_id]);
    expect(jobs.find(j => j.visit.appointment?.return_visit)?.visit.status).toBe("completed");
    await audit.assertClean(page);
  } finally {
    await server.stop();
  }
});
