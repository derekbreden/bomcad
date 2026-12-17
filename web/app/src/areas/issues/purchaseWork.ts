import { formatShortDate } from "../../lib/format";
import type { Sheet } from "../../kept/sheet";
import { declareKind, type KeptWork, type WorkRevision } from "../../kept/work";
import { cents, cost, currencies, maxCents, type Offer } from "./purchase";

/** A purchase someone weighed on their own: the quote, the money they have and what they decided. */
export interface PurchaseDecision {
  title: string;
  supplier: string;
  quote: string;
  currency: string;
  price: string;
  extras: string;
  available: string;
  decision: string;
  reason: string;
}

export const decisions = ["Approve", "Hold for review", "Decline"];

const limits: Record<keyof PurchaseDecision, number> = {
  title: 120, supplier: 180, quote: 120, currency: 3, price: 24, extras: 24, available: 24, decision: 20, reason: 2000,
};

export const blankDecision = (): PurchaseDecision => ({
  title: "", supplier: "", quote: "", currency: "USD", price: "", extras: "", available: "", decision: "", reason: "",
});

export function decisionOffer(fields: PurchaseDecision): Offer {
  return {
    supplier: fields.supplier.trim(), quote: fields.quote.trim(), currency: fields.currency, account: "", terms: "",
    price_cents: cents(fields.price) ?? -1, extras_cents: cents(fields.extras.trim() || "0") ?? -1,
  };
}

/** The quote's total and what the budget would hold after it, or null where the figures don't read. */
export function decisionAmounts(fields: PurchaseDecision) {
  const offer = decisionOffer(fields);
  const total = offer.price_cents + offer.extras_cents;
  const valid = offer.price_cents > 0 && offer.extras_cents >= 0 && total <= maxCents;
  const available = cents(fields.available);
  return { offer, total: valid ? total : null, available, remaining: valid && available !== null ? available - total : null };
}

function decisionProblem(fields: PurchaseDecision) {
  if (!fields.title.trim()) return "Name the purchase.";
  if (!fields.supplier.trim() || !fields.quote.trim()) return "Enter the supplier and the quote reference.";
  const { total, available } = decisionAmounts(fields);
  if (total === null) return "Enter a positive quote and costs to two decimal places.";
  if (available === null) return "Enter the available budget to two decimal places.";
  if (!decisions.includes(fields.decision)) return "Choose a decision.";
  if (!fields.reason.trim()) return "Give the reason for the decision.";
  return "";
}

function readDecision(value: unknown): PurchaseDecision | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return;
  const record = value as Record<string, unknown>;
  const fields = blankDecision();
  for (const key of Object.keys(fields) as (keyof PurchaseDecision)[]) {
    const text = record[key];
    if (typeof text !== "string" || text.length > limits[key]) return;
    fields[key] = text;
  }
  if (!currencies.includes(fields.currency) || (fields.decision && !decisions.includes(fields.decision))) return;
  return fields;
}

const trimmed = (fields: PurchaseDecision): PurchaseDecision => Object.fromEntries(
  Object.entries(fields).map(([key, text]) => [key, text.trim()]),
) as unknown as PurchaseDecision;

export const purchaseDecisions = declareKind<PurchaseDecision>({
  name: "purchase-decision", noun: "purchase decision", prefix: "PUR", page: "capital-requests/", arena: "capex",
  title: fields => fields.title.trim() || "Untitled purchase",
  fields: readDecision, problem: decisionProblem, revised: trimmed,
});

/** The paper of one revision of a decision. */
export function decisionSheet(work: KeptWork<PurchaseDecision>, revision: WorkRevision<PurchaseDecision>): Sheet {
  const fields = revision.fields;
  const { offer, total, available, remaining } = decisionAmounts(fields);
  const money = (amount: number) => cost(offer, amount);
  return {
    heading: ["Purchase decision", work.id, revision.revision > 1 && "Revision " + revision.revision,
      formatShortDate(revision.savedAt.slice(0, 10), true)].filter(Boolean).join(" · "),
    title: fields.title,
    lines: [fields.supplier + " · " + fields.quote],
    figures: [
      { label: "Quoted price", value: money(offer.price_cents) },
      ...(offer.extras_cents > 0 ? [{ label: "Additional costs", value: money(offer.extras_cents) }] : []),
      { label: "Quote total · " + offer.currency, value: money(total ?? 0), strong: true },
      { label: "Available before purchase", value: money(available ?? 0) },
      { label: (remaining ?? 0) < 0 ? "Over budget" : "Would remain after purchase", value: money(Math.abs(remaining ?? 0)), strong: true },
    ],
    sections: [{ heading: fields.decision, text: fields.reason }],
  };
}
