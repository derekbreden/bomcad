import { formatShortDate } from "../../lib/format";
import type { Sheet } from "../../kept/sheet";
import { declareKind, type KeptWork, type WorkRevision } from "../../kept/work";

/** What a customer said back on a ticket that looked done, and what happens next. */
export interface FollowUp {
  ticket: string;
  original: string;
  previous: string;
  reply: string;
  decision: string;
  next: string;
}

export const followUpDecisions = ["Reopen", "Keep closed", "Check further"];
export const followUpLimits: Record<keyof FollowUp, number> = {
  ticket: 80, original: 500, previous: 2000, reply: 3000, decision: 20, next: 500,
};

export const blankFollowUp = (): FollowUp => ({ ticket: "", original: "", previous: "", reply: "", decision: "", next: "" });

/** The ticket link as a web address that can be opened, or "" when it isn't one. */
export function ticketAddress(value: string) {
  try {
    const url = new URL(value);
    return ["https:", "http:"].includes(url.protocol) && !url.username && !url.password ? url.href : "";
  } catch {
    return "";
  }
}

/** The ticket reference a ticket link names, such as SUP-12, or "" when it names none or several. */
export function ticketReference(address: string) {
  const references = new Set(new URL(address).pathname.split("/")
    .filter(part => part.length <= followUpLimits.ticket && /^[a-z][a-z0-9]*-\d+$/i.test(part))
    .map(part => part.toUpperCase()));
  return references.size === 1 ? [...references][0] : "";
}

function followUpProblem(fields: FollowUp) {
  if (fields.original.trim() && !ticketAddress(fields.original.trim())) return "Enter a full http:// or https:// ticket link.";
  if (!fields.ticket.trim() || !fields.reply.trim() || !followUpDecisions.includes(fields.decision)) {
    return "Enter the ticket reference, the customer reply and a decision.";
  }
  return "";
}

function readFollowUp(value: unknown): FollowUp | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return;
  const record = value as Record<string, unknown>;
  const fields = blankFollowUp();
  for (const key of Object.keys(fields) as (keyof FollowUp)[]) {
    const text = record[key];
    if (typeof text !== "string" || text.length > followUpLimits[key]) return;
    fields[key] = text;
  }
  if (fields.decision && !followUpDecisions.includes(fields.decision)) return;
  return fields;
}

const revisedFollowUp = (fields: FollowUp): FollowUp => ({
  ticket: fields.ticket.trim(), original: ticketAddress(fields.original.trim()), previous: fields.previous.trim(),
  reply: fields.reply.trim(), decision: fields.decision, next: fields.next.trim(),
});

export const followUps = declareKind<FollowUp>({
  name: "follow-up", noun: "follow-up note", prefix: "NOTE", page: "customer-support/", arena: "support",
  title: fields => fields.ticket.trim() ? fields.ticket.trim() + " follow-up" : "Untitled follow-up",
  fields: readFollowUp, problem: followUpProblem, revised: revisedFollowUp,
});

/** The paper of one revision of a follow-up note. */
export function followUpSheet(work: KeptWork<FollowUp>, revision: WorkRevision<FollowUp>): Sheet {
  const fields = revision.fields;
  return {
    heading: ["Follow-up note", work.id, revision.revision > 1 && "Revision " + revision.revision,
      formatShortDate(revision.savedAt.slice(0, 10), true)].filter(Boolean).join(" · "),
    title: fields.ticket + " follow-up",
    lines: fields.original ? [fields.original] : [],
    sections: [
      ...(fields.previous ? [{ heading: "Previous check", text: fields.previous }] : []),
      { heading: "New customer reply", text: fields.reply },
      { heading: "Decision", text: fields.decision },
      ...(fields.next ? [{ heading: "Next step", text: fields.next }] : []),
    ],
  };
}
