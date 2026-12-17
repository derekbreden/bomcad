import { occupiedSlot, serviceKey as key } from "./visitSlots";
import { dayAfter, visitDates } from "./visitDates";
import { selectable, unworked, type Revision, type SelectedVisit } from "./agreements";
import { sampleIssues } from "./sampleIssues";
import { todayIsoDate } from "../../lib/format";
import type { LiveServiceCustomer } from "../books/components/ServiceCrmPanel";
import type { ScheduleInput, VisitOrder } from "./ScheduleVisit";
import type { Job, VisitAssignment } from "./work";
import seed from "../../../../../crates/samples/src/service_board.json";

export function browserWork(profile: Parameters<typeof sampleIssues>[1] = "local_service") {
  const jobs: Job[] = [];
  const bills = new Map<string, {
    invoice_id: string; customer_name: string; customer_id: string; date: string; due_date: string;
    total: string; open_amount: string; visit_id: string; status: string;
    payments: { date: string; amount: string }[];
  }>();
  const today = todayIsoDate();
  const { issues, members, details, addProject, addIssue, addComment, recordReturn, restoreHeldMachiningReview } = sampleIssues(today, profile);
  const customers = new Map<string, LiveServiceCustomer>();
  const checkSlot = (job: Job, date: string, existing = jobs) => {
    const ref = job.visit.appointment?.return_visit;
    if (ref) {
      const prior = existing.find(j => j.visit.visit_id === ref.original)?.visit;
      const earlier = prior?.appointment?.start_time;
      const current = job.visit.appointment?.start_time;
      if (!prior || prior.status !== "completed" || date < prior.visit_date ||
          date === prior.visit_date && current && earlier && current <= earlier) {
        throw new Error("Schedule the return after the original visit.");
      }
    }
    const conflict = occupiedSlot(job, date, existing);
    if (conflict) throw new Error(conflict.message);
  };
  const move = (visits: SelectedVisit[], from: string, to: string, assignment?: VisitAssignment) => {
    const ids = visits.map(v => v.visit_id);
    const selected = jobs.filter(job => ids.includes(job.visit.visit_id));
    if (visits.some(v => selected.find(j => j.visit.visit_id === v.visit_id)?.revision !== v.revision)) {
      throw new Error("A visit changed. Review the current date, time and crew before trying again.");
    }
    if ((!assignment && from === to) || !ids.length || selected.length !== ids.length ||
        selected.some(({ visit }) => visit.status !== "scheduled" || visit.visit_date !== from)) {
      throw new Error("Choose scheduled visits and a different date.");
    }
    if (assignment) {
      if (ids.length !== 1) throw new Error("Choose one visit to change the time or crew.");
      const job = structuredClone(selected[0]);
      job.visit.crew_id = assignment.crew_id;
      job.visit.appointment = { ...job.visit.appointment, start_time: assignment.start_time };
      if (assignment.crew_instructions !== undefined) job.visit.appointment.crew_instructions = assignment.crew_instructions.trim() || undefined;
      job.visit.visit_date = to;
      checkSlot(job, to);
      selected[0].visit = job.visit;
      selected[0].revision = job.revision + 1;
      return;
    }
    selected.forEach(job => checkSlot(job, to));
    selected.forEach(job => { job.visit.visit_date = to; job.revision = job.revision + 1; });
  };
  const revise = (input: Revision) => {
    const { action, visits, agreement_id } = input;
    const reason = input.reason.trim();
    if (!reason || reason.length > 300) throw new Error("Give a reason in 300 characters or fewer.");
    const crew = input.crew_id?.trim();
    if (action === "assign" && !crew && !input.start_time) throw new Error("Enter a new crew or start time.");
    const ids = new Set(visits.map(v => v.visit_id));
    if (!ids.size || ids.size !== visits.length) throw new Error("Choose each visit once, from one agreement.");
    const existing = jobs.filter(j => !ids.has(j.visit.visit_id));
    const changes = visits.map(({ visit_id, revision }) => {
      const current = jobs.find(j => j.visit.visit_id === visit_id);
      if (!current || revision !== current.revision) throw new Error("The schedule changed. Refresh and choose the visits again.");
      if (current.visit.appointment?.agreement?.id !== agreement_id) throw new Error("Choose visits on this agreement.");
      if (!selectable(current, action)) throw new Error("Only unworked visits can be changed.");
      const updated = structuredClone(current);
      updated.revision = revision + 1;
      const visit = updated.visit;
      const apt = visit.appointment!;
      if (action === "assign") {
        visit.crew_id = crew || visit.crew_id;
        apt.start_time = input.start_time || apt.start_time;
      } else visit.status = action === "skip" ? "skipped" : "scheduled";
      apt.agreement!.changes.push({ action, reason, crew_id: visit.crew_id, start_time: apt.start_time, by: "You", at: new Date().toISOString() });
      if (visit.status === "scheduled") checkSlot(updated, visit.visit_date, existing);
      existing.push(updated);
      return { current, updated };
    });
    changes.forEach(({ current, updated }) => Object.assign(current, updated));
  };
  const schedule = (input: ScheduleInput, sale?: VisitOrder) => {
    const returning = input.source === "return_visit";
    const previous = jobs.find(({visit:v}) => returning ? v.visit_id === input.original : v.route_id === input.route_id);
    if (returning && (previous?.visit.status !== "completed" || previous.visit.appointment?.return_visit ||
        input.repeat || input.project_key || input.sales_line || !input.ticket_key || !input.ticket_version)) {
      throw new Error("Choose the original completed job and its support ticket.");
    }
    const callback = returning ? {original:input.original!, ticket_key:input.ticket_key!} : undefined;
    if (!returning && previous?.visit.appointment?.sales_line || input.sales_line && (
        !sale || input.repeat || jobs.some(({visit}) => {
          const booked = visit.appointment?.sales_line;
          return booked?.order_id === input.sales_line?.order_id && booked?.line_no === input.sales_line?.line_no;
        }))) throw new Error("Open the booked visit to change its date or crew.");
    const id = String(jobs.length + 101);
    const customerId = previous?.visit.customer_id ?? input.customer_id ?? "CUST-" + id;
    const existing = customers.get(customerId);
    if (!existing && input.customer_id && !sale) throw new Error("Choose an active customer.");
    if (!existing && !sale && input.customer && [...customers.values()].some(c => key(c.name) === key(input.customer!))) {
      throw new Error(`Choose ${input.customer} from your existing customers.`);
    }
    const customer: LiveServiceCustomer = existing ? structuredClone(existing) : {
      customer_id: customerId, name: sale?.customer ?? input.customer!, phone: input.phone, payment_terms_days: sale?.terms ?? input.payment_terms_days ?? 15, properties: [],
    };
    const site = previous?.visit.property_id ?? input.property_id;
    const label = input.location?.trim() || customer.name;
    const saved = customer.properties.find(p => site ? p.property_id === site : key(p.label) === key(label));
    if (!saved && (site || (!input.location?.trim() && customer.properties.length))) {
      throw new Error("Choose a service location or enter a new one.");
    }
    const propertyId = saved?.property_id ?? "SITE-" + id;
    if (!saved) customer.properties.push({ property_id: propertyId, label });
    const name = returning ? "Return visit · " + previous!.name : previous?.name ?? input.name!;
    const price = returning ? "0.00" : previous?.subtotal ?? Number(input.price).toFixed(2);
    if (!name || !customer.name || (!previous && !input.price?.trim()) || !Number.isFinite(Number(price)) || Number(price) < 0) throw new Error("Enter the job, customer and agreed price.");
    const location = returning ? previous!.location : saved?.label ?? label;
    const job: Job = {
      revision: 1,
      visit: {
        visit_id: id, route_id: returning ? previous!.visit.route_id : input.route_id ?? "JOB-" + id, customer_id: customerId, property_id: propertyId,
        visit_date: input.visit_date, status: "scheduled", notes: input.notes, crew_id: input.crew_id, duration_minutes: 0,
        appointment: { return_visit:callback, sales_line: input.sales_line, project_key: input.project_key, start_time: input.start_time, crew_instructions: input.crew_instructions },
      },
      name, customer: customer.name, location: location === customer.name ? "" : location,
      currency: sale?.currency ?? "USD", terms_days: customer.payment_terms_days ?? 15,
      lines: [{ description: name, quantity: sale?.quantity ?? "1", unit_price: sale?.rate ?? price, amount: price }], issues: [],
      subtotal: price, tax_amount: "0", total: price,
    };
    const dates = visitDates(input.visit_date, input.repeat);
    dates.forEach(date => checkSlot(job, date));
    if (callback) recordReturn(callback.ticket_key,callback.original,id,{status:"scheduled",version:input.ticket_version!});
    customers.set(customerId, customer);
    const booked = dates.map((visit_date, index) => {
      const item = structuredClone(job);
      item.visit.visit_date = visit_date;
      item.visit.visit_id = String(Number(id) + index);
      if (input.repeat) item.visit.appointment!.agreement = {
        ...input.repeat, id, position: index + 1, original_date: visit_date, changes: [],
      };
      return item;
    });
    jobs.push(...booked);
    return structuredClone(booked[0].visit);
  };
  const linked = (id: string) => details.filter((d) => d.links.some(({ target }) =>
    target.kind === "domain_entity" && target.entity_kind === "service_visit" && target.entity_id === id,
  ));
  const complete = (id: string) => {
    const job = jobs.find((j) => j.visit.visit_id === id);
    const visit = job?.visit;
    if (!visit) throw new Error("This visit could not be found.");
    if (visit.status === "completed") return;
    if (visit.status !== "scheduled") throw new Error("Only scheduled visits can be completed.");
    if (visit.visit_date > todayIsoDate()) throw new Error("This visit is in the future. If the crew went early, change the visit date first.");
    if (linked(id).some(({ issue }) => issue.status_category !== "done")) throw new Error("Resolve the open tickets before completing this visit.");
    const callback = visit.appointment?.return_visit;
    if (callback) recordReturn(callback.ticket_key,callback.original,id,{status:"completed"});
    visit.status = "completed";
    job.revision = job.revision + 1;
  };
  const cancelReturn = (selection: SelectedVisit, reason: string) => {
    const job = jobs.find(j => j.visit.visit_id === selection.visit_id);
    const callback = job?.visit.appointment?.return_visit;
    if (!job || selection.revision !== job.revision || job.visit.status !== "scheduled" || !callback || !unworked(job.visit)) {
      throw new Error("Choose a scheduled return before the crew starts work.");
    }
    recordReturn(callback.ticket_key, callback.original, selection.visit_id, {status:"cancelled",reason});
    job.visit.status = "cancelled";
    job.revision++;
  };
  if (profile === "local_service") {
    const project = addProject(seed.project);
    const visit = schedule({
      source: "job", ...seed.visit, crew_id: seed.visit.crew, project_key: project.key, visit_date: today,
    });
    const blocker = addIssue({
      project_key: project.key, ...seed.blocker, priority: "high", due_date: today,
      initial_links: [{ kind: "domain_entity", entity_kind: "service_visit", entity_id: visit.visit_id, label: seed.visit.name }],
    });
    addComment(blocker, seed.blocker.reply, seed.blocker.contact);
    for (const item of seed.issues) addIssue({ ...item, project_key: project.key }, item.status);
    for (const { daysAgo, nextWeek, ...entry } of [
      { name: "Weekly Residential Mow & Edge", customer: "Marcus & Elena Henderson", location: "418 Maple Creek Dr",
        price: "75", daysAgo: 6, start_time: "10:30:00", nextWeek: true },
      { name: "Weekly Commercial Grounds Maintenance", customer: "Oakridge Dental Plaza", location: "1250 Commerce Pkwy",
        price: "220", daysAgo: 5, start_time: "11:30:00", nextWeek: true },
      { name: "Biweekly Lawn & Bed Care", customer: "Priya Patel Residence", location: "882 Birchwood Ln",
        price: "85", daysAgo: 2, start_time: "09:30:00" },
      { name: "Weekly HOA Turf & Trim", customer: "Riverview HOA Commons", location: "200 Riverwalk Blvd",
        price: "340", daysAgo: 1, start_time: "08:00:00", crew_id: "South crew" },
    ]) {
      const crew = "crew_id" in entry ? entry.crew_id : "North crew";
      const stop = schedule({ ...entry, source: "job", crew_id: crew, project_key: project.key,
        visit_date: dayAfter(today, -daysAgo) });
      complete(stop.visit_id);
      if (nextWeek) schedule({ source: "route", route_id: stop.route_id, crew_id: "North crew",
        project_key: project.key, visit_date: dayAfter(today, 7 - daysAgo), start_time: entry.start_time,
        repeat: { cadence: "weekly", count: 12 } });
    }
  }

  return {
    issues, members, schedule, move, complete, revise, cancelReturn, restoreHeldMachiningReview,
    invoices: () => structuredClone([...bills.values()].reverse()),
    invoice(id: string, date: string) {
      const job = jobs.find(({ visit }) => visit.visit_id === id);
      if (!job || job.visit.status !== "completed" || job.visit.appointment?.sales_line || job.visit.billed_invoice_id || Number(job.total) <= 0) {
        throw new Error("Choose a completed visit that hasn’t been invoiced.");
      }
      if (!date || date < job.visit.visit_date) throw new Error("Choose the visit date or later.");
      const invoice_id = "INV-" + id;
      bills.set(invoice_id, {
        invoice_id, visit_id: id, customer_id: job.visit.customer_id, customer_name: job.customer, date,
        due_date: dayAfter(date, job.terms_days), total: job.total, open_amount: job.total, status: "open", payments: [],
      });
      job.visit.billed_invoice_id = invoice_id;
      job.revision = job.revision + 1;
      job.visit.billed_invoice_date = date;
      return { invoices: [{ invoice_id }] };
    },
    collect(id: string, date: string, amount: string) {
      const bill = bills.get(id);
      if (!bill) throw new Error("Choose a posted invoice.");
      if (!date || date < bill.date) throw new Error("Choose the invoice date or later.");
      const cents = Math.round(Number(amount) * 100);
      const remaining = Math.round(Number(bill.open_amount) * 100) - cents;
      if (!Number.isSafeInteger(cents) || cents <= 0 || remaining < 0) throw new Error("Enter an amount up to the balance due.");
      bill.payments.push({ date, amount: (cents / 100).toFixed(2) });
      bill.open_amount = (remaining / 100).toFixed(2);
      if (remaining === 0) bill.status = "paid";
    },
    customers: () => structuredClone([...customers.values()]),
    jobs: () => structuredClone(jobs.map((job) => ({
      ...job, issues: linked(job.visit.visit_id).map(({ issue, comments }) => ({
        key: issue.key, title: issue.title, description: issue.description, open: issue.status_category !== "done",
        note: comments.filter((c) => !c.internal_only).at(-1)?.body,
      })),
    })).sort(({ visit: a }, { visit: b }) =>
      Number(a.status !== "scheduled") - Number(b.status !== "scheduled") ||
      (a.status === "scheduled" ? 1 : -1) * a.visit_date.localeCompare(b.visit_date) ||
      (a.appointment?.start_time ?? "24:00").localeCompare(b.appointment?.start_time ?? "24:00"))),
  };
}
