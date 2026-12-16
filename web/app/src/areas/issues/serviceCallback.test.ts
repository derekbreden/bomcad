import { expect, it } from "vitest";
import { todayIsoDate } from "../../lib/format";
import { selectedVisit } from "./agreements";
import { routeStop } from "./CrewRoute";
import { browserWork } from "./sampleWork";
import { followUp, nextContact, supportLog } from "./support";
import { dayAfter } from "./visitDates";
import { readyToInvoice } from "./work";

it("keeps the customer's promise through a moved, cancelled and replaced return in the trial", async () => {
  const desk = browserWork();
  const tenant = "service";
  const {issues} = desk;
  const original = desk.jobs().find(j => j.visit.status === "completed")!.visit;
  const {issue,links} = await issues.createIssue(tenant,{
    project_key:"SUP", title:"Streaks on the door", issue_type:"task", priority:"high",
    initial_links:[{kind:"domain_entity",entity_kind:"service_visit",entity_id:original.visit_id}],
  });
  const read = () => issues.getIssue(tenant,issue.key);
  const promise = await issues.recordContact(tenant,issue.key,{expected_version:issue.version,action:"plan",
    next_step:"Call after the crew finishes.",next_at:new Date(Date.now()+3600000).toISOString()});
  const now = todayIsoDate();
  const book = (ticket_version:number,id=original.visit_id,visit_date=now) => desk.schedule({source:"return_visit",original:id,
    ticket_key:issue.key,ticket_version,visit_date,start_time:"16:00:00",crew_id:"South",crew_instructions:"Polish both panes."});
  expect(() => book(issue.version)).toThrow();
  expect(() => book(promise.issue.version,"other")).toThrow();
  const first = book(promise.issue.version);
  const booked = await read();
  expect(booked.allowed_transitions.map(t=>t.name)).not.toContain("Record answer");
  expect(() => book(booked.issue.version, original.visit_id,dayAfter(now,1))).toThrow("already scheduled");
  await expect(issues.removeLink(tenant,issue.key,links[0].id)).rejects.toThrow();
  await expect(issues.addLink(tenant,issue.key,{target:{kind:"domain_entity",entity_kind:"service_visit",entity_id:first.visit_id}})).rejects.toThrow();
  const firstJob = () => desk.jobs().find(j => j.visit.visit_id === first.visit_id)!;
  const selected = selectedVisit(firstJob());
  expect(() => desk.move([selected],now,dayAfter(original.visit_date,-1))).toThrow("after");
  desk.move([selected],now,dayAfter(now,1));
  expect(() => desk.cancelReturn(selected,"No access")).toThrow();
  desk.cancelReturn(selectedVisit(firstJob()),"No access");
  expect(firstJob().visit.status).toBe("cancelled");
  const second = book((await read()).issue.version);
  expect(second.property_id).toBe(original.property_id);
  expect(second.appointment?.agreement).toBeUndefined();
  expect(second.appointment?.sales_line).toBeUndefined();
  const stop = desk.jobs().find(j => j.visit.visit_id === second.visit_id)!;
  const customer = desk.customers().find(c => c.customer_id === second.customer_id)!;
  expect(routeStop(stop,customer).held).toBe(false);
  Object.assign(customer.properties[0], {street:"49 New Road",gate_code:"7761",notes:"Key under the mat"});
  expect(routeStop(stop,customer)).toMatchObject({held:true,location:stop.location,code:"",instructions:""});
  desk.complete(second.visit_id);
  const completed = await read();
  expect(completed.issue.status).toBe("new");
  expect(followUp(completed.issue,Date.now()).label).toBe("Record the answer");
  expect(nextContact(completed.issue)?.next_step).toContain("Call after");
  expect(supportLog(completed.issue).map(c=>c.status)).toEqual([undefined,"scheduled","cancelled","scheduled","completed"]);
  expect(() => desk.invoice(second.visit_id, now)).toThrow();
  expect(desk.jobs().filter(j => j.visit.customer_id === original.customer_id && readyToInvoice(j)).map(j=>j.visit.visit_id))
    .toEqual([original.visit_id]);
  const follow = await issues.transitionIssue(tenant,issue.key,{action:"Record answer",comment:"Glass repolished.",
    expected_version:completed.issue.version});
  expect(nextContact(follow.issue)?.next_step).toContain("Call after");
  expect(() => book(follow.issue.version)).toThrow();
  const confirmed = await issues.transitionIssue(tenant,issue.key,{action:"Confirm resolution",comment:"The glass is clean.",
    expected_version:follow.issue.version});
  expect(nextContact(confirmed.issue)).toBeUndefined();
});
