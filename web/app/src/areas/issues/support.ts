import type { IssueRecord, RecordContactRequest } from "../../api/issuesClient";

export type ContactKind = RecordContactRequest["action"];

export type Contact = {
  kind: ContactKind | "stage" | "visit";
  status?: "scheduled" | "completed" | "cancelled";
  original?: string;
  visit_id?: string;
  action?: string;
  commentId?: string | null;
  by: string;
  actorId: string;
  at: string;
  note?: string | null;
  next_at?: string | null;
  next_step?: string | null;
};

interface InboxState {
  request: number;
  opened: number;
  replied?: number;
  invited?: number;
  first_day?: string;
  hosted: boolean;
  release?: string;
  reached?: number;
  follow_up?: number;
  asked?: number;
  confirmed?: number;
}

export function supportLog(issue: IssueRecord): Contact[] {
  return (issue.custom_fields.support_log ?? []) as Contact[];
}

function inbox(issue: IssueRecord) {
  const fields = issue.custom_fields;
  const data = fields.private_inbox as InboxState | undefined;
  return fields.conversation && data && Number.isSafeInteger(data.request) && data.request > 0 &&
    Number.isFinite(data.opened) ? data : undefined;
}

export function lastReturn(issue: IssueRecord) {
  return [...supportLog(issue)].reverse().find(c => c.kind === "visit");
}

export function supportAction(issue: IssueRecord, name: string) {
  const last = lastReturn(issue);
  if (last && name === "Record release") return false;
  return last?.status !== "scheduled" || ["Investigate", "Wait for customer"].includes(name);
}

export function nextContact(issue: IssueRecord) {
  const last = [...supportLog(issue)].reverse().find(s => s.kind !== "visit" && (s.kind !== "stage" || s.action === "Confirm resolution"));
  return last?.next_at && last.next_step ? last : undefined;
}

export function recordContact(issue: IssueRecord, input: RecordContactRequest, by: string, at: string) {
  const { action, next_at } = input;
  const scheduled = next_at != null;
  const prior = nextContact(issue);
  if (issue.status_category === "done") throw new Error("Reopen this ticket before recording contact.");
  if (action === "ask" && issue.status !== "follow_up") throw new Error("Record the answer or verify delivery before asking if it helped.");
  if (action === "withdraw" && (!prior || scheduled)) throw new Error("Choose an outstanding promise to withdraw.");
  if (action === "plan" && !scheduled) throw new Error("Choose when to contact the customer.");
  if (!["ask", "reply", "plan", "withdraw"].includes(action)) throw new Error("Choose a support action.");
  const next_step = input.next_step?.trim();
  const note = input.note?.trim();
  const bytes = (value: string) => new TextEncoder().encode(value).length;
  if (scheduled !== (input.next_step != null) || (scheduled && (!next_step || !Number.isFinite(Date.parse(next_at)) || bytes(next_step) > 400))) {
    throw new Error("Give the next contact a time and a purpose.");
  }
  if (!note && (input.note != null || action !== "plan" || prior) || note && bytes(note) > 2000) {
    throw new Error("Record what happened in a short internal note.");
  }
  const entry: Contact = { kind: action, by, actorId: by, at, note, next_at, next_step };
  issue.custom_fields.support_log = [...supportLog(issue), entry];
  issue.updated_at = at;
  issue.version++;
}

function nextAction(issue: IssueRecord, message: InboxState | undefined, stage?: Contact, touch?: Contact) {
  const started = stage ? Date.parse(stage.at) : Date.parse(issue.created_at);
  const point = (label: string, context: string, since = started, waiting = false) => ({ label, context, since, waiting });
  const waiting = (since: number) => point("Waiting for customer", "Asked if it helped", since, true);
  if (message?.follow_up) return point("Reply to the customer", "New inbox reply", message.follow_up * 1000);
  if (issue.status === "closed") return point("Confirmed", "Customer confirmed", message?.confirmed ? message.confirmed * 1000 : started);
  if (message && !message.replied) return point("Send the first reply", "Inbox request", message.opened * 1000);
  const visit = lastReturn(issue);
  if (visit?.status === "scheduled") return point("Check the return visit", "Crew visit booked", Date.parse(visit.at));
  if (issue.status === "waiting_on_customer") {
    if (visit?.status === "completed" && Date.parse(visit.at) >= started) {
      return point("Resume investigation", "Crew finished", Date.parse(visit.at));
    }
    return point("Waiting for customer", "Waiting for details", started, true);
  }
  if (message && issue.status !== "in_progress" && message.asked) return waiting(message.asked * 1000);
  if (message?.invited && !message.release && stage?.action !== "Reopen") {
    if (message.asked) return waiting(message.asked * 1000);
    if (message.first_day) return point("Check the first job", "Signed in " + message.first_day, message.invited * 1000);
    return point("Check sign-in", "Invitation created", message.invited * 1000);
  }
  if (visit?.status === "completed" && ["new", "in_progress"].includes(issue.status) &&
    !(stage?.action === "Reopen" && Date.parse(stage.at) >= Date.parse(visit.at))) {
    return point("Record the answer", "Crew finished", Date.parse(visit.at));
  }
  if (visit?.status === "cancelled" && issue.status !== "follow_up") {
    return point("Review the next step", "Return cancelled", Date.parse(visit.at));
  }
  if (issue.status === "new") return point(touch ? "Investigate" : "Send the first reply", touch ? "Last contact" : "New request",
    touch ? Date.parse(touch.at) : started);
  if (issue.status === "released") {
    const context = message?.release ? "Released " + message.release : "Released";
    return point(message && !message.hosted ? "Check the installed version" : "Verify delivery", context);
  }
  if (issue.status === "follow_up") {
    if (touch?.kind === "ask") return waiting(Date.parse(touch.at));
    const delivered = stage?.action === "Verify delivery" || message?.reached;
    return point("Ask if it helped", delivered ? "Delivery verified" : "Answer recorded",
      message?.reached ? message.reached * 1000 : started);
  }
  return point("Update the customer", stage?.action === "Reopen" ? "Reopened" : "Investigating", started);
}

export function followUp(issue: IssueRecord, now: number) {
  const message = inbox(issue);
  const log = supportLog(issue);
  const stage = [...log].reverse().find(c => c.kind === "stage");
  const touch = [...log.slice(stage ? log.lastIndexOf(stage) + 1 : 0)].reverse().find(c => c.kind === "ask" || c.kind === "reply");
  const action = nextAction(issue, message, stage, touch);
  const promise = nextContact(issue);
  const due = promise?.next_at ? Date.parse(promise.next_at) : undefined;
  const late = due !== undefined && due <= now;
  const closed = issue.status_category === "done";
  const group = closed ? 5 : late ? 0 : message?.follow_up || action.label === "Send the first reply" ? 1 :
    action.waiting ? 4 : due != null || ["follow_up", "released"].includes(issue.status) ? 2 : 3;
  return { ...action, issue, group, promise, due, late, closed, message, stage, visit:lastReturn(issue) };
}

export function byUrgency(a: ReturnType<typeof followUp>, b: ReturnType<typeof followUp>) {
  return a.group - b.group || (a.closed ? b.since - a.since : a.group === 1 ? a.since - b.since :
    (a.due ?? Infinity) - (b.due ?? Infinity) || a.since - b.since) || a.issue.key.localeCompare(b.issue.key);
}

export function elapsed(from: number, now: number) {
  const m = Math.floor((now - from) / 60000);
  if (m <= 0) return "just now";
  if (m < 60) return m + " min";
  const h = Math.floor(m / 60);
  if (h < 24) return h + "h" + (m % 60 ? " " + m % 60 + "m" : "");
  return Math.floor(h / 24) + "d" + (h % 24 ? " " + h % 24 + "h" : "");
}
