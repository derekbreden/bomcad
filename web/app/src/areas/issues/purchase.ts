import type { IssueRecord, TransitionIssueRequest } from "../../api/issuesClient";
import { formatMoney } from "../../lib/format";
import type { ReviewEntry } from "./engineeringReview";

export const currencies = ["USD", "CAD", "EUR", "GBP", "AUD", "NZD"];
export const maxCents = 99_999_999_999_999;

export interface Offer {
  supplier: string;
  quote: string;
  terms: string;
  account: string;
  currency: string;
  price_cents: number;
  extras_cents: number;
}

export interface PurchaseEntry extends ReviewEntry {
  revision: number;
  title: string;
  purpose: string;
  offer: Offer;
  balance: number | null;
}

export function purchase(issue: IssueRecord) {
  return issue.custom_fields?.purchase as Offer | undefined;
}

export function signedSteps(issue: IssueRecord) {
  return (issue.custom_fields.purchase_log ?? []) as PurchaseEntry[];
}

export function cents(value: string) {
  const match = /^(\d+|\d{1,3}(?:,\d{3})+)(?:\.(\d{1,2}))?$/.exec(value.trim());
  if (!match) return null;
  const amount = Number(match[1].replaceAll(",", "")) * 100 + Number((match[2] ?? "").padEnd(2, "0"));
  return amount <= maxCents ? amount : null;
}

export function total(offer: Offer) {
  return offer.price_cents + offer.extras_cents;
}

export function cost(offer: Offer, amount = total(offer), signed = false) {
  return formatMoney(amount / 100, offer.currency, signed);
}

export function offerError(offer: Offer, purpose: string) {
  if (!purpose.trim() || [offer.supplier, offer.quote, offer.account, offer.terms].some(
    (s) => typeof s !== "string" || !s.trim() || [...s].length > 2000,
  )) return "Enter the purpose, supplier, quote, terms and budget.";
  if (!currencies.includes(offer.currency)) return "Choose a currency for the purchase and budget.";
  if (!Number.isSafeInteger(offer.price_cents) || !Number.isSafeInteger(offer.extras_cents) ||
    offer.price_cents <= 0 || offer.extras_cents < 0 || total(offer) > maxCents) return "Check the price and additional costs.";
  return null;
}

const matches = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

export function checkPurchase(issue: IssueRecord, capital: boolean, before?: IssueRecord) {
  const offer = purchase(issue);
  if (!matches(issue.custom_fields.purchase_log, before?.custom_fields.purchase_log)) {
    throw new Error("Only a purchase action can record a decision.");
  }
  if (!!offer !== capital || ("purchase" in issue.custom_fields) !== capital) {
    throw new Error("Use a purchase request on a capital purchases board.");
  }
  if (!offer) return;
  if (before && before.status !== "draft" && (!matches(purchase(before), offer) ||
      issue.title !== before.title || issue.description !== before.description)) {
    throw new Error("Return or reopen this request before changing the purchase.");
  }
  const error = offerError(offer, issue.description);
  if (error) throw new Error(error);
}

export function recordPurchase(issue: IssueRecord, request: TransitionIssueRequest, by: string, at: string) {
  const offer = purchase(issue);
  const balance = request.budget_available_cents ?? null;
  const action = request.action;
  if (balance !== null && !(offer && action === "Verify budget")) {
    throw new Error("Record the available amount when verifying the budget.");
  }
  if (!offer) return;
  if (action === "Verify budget" && (balance === null || !Number.isSafeInteger(balance) || balance < total(offer) || balance > maxCents)) {
    throw new Error("Enter enough available funds to cover this quote or return the request.");
  }
  const steps = signedSteps(issue);
  const last = steps.at(-1);
  if (["Approve purchase", "Decline purchase"].includes(action) && (last?.action !== "Verify budget" ||
    !matches(last.offer, offer) || last.title !== issue.title || last.purpose !== issue.description ||
    last.balance === null || last.balance < total(offer))) throw new Error("Verify the budget for these terms first.");
  const revision = (last?.revision ?? 0) + Number(action === "Submit request");
  const entry: PurchaseEntry = {
    action, by, actorId: by, at, note: request.comment?.trim() ?? "", revision, title: issue.title,
    purpose: issue.description, balance, offer: structuredClone(offer),
  };
  issue.custom_fields.purchase_log = [...steps, entry];
}

export function currentApproval(issue: IssueRecord) {
  const entry = signedSteps(issue).at(-1);
  return entry?.action === "Approve purchase" && issue.resolution === "approved" && issue.status === "decided" &&
    matches(entry.offer, purchase(issue)) && entry.title === issue.title && entry.purpose === issue.description ? entry : null;
}

export function sharingBudget(issue: IssueRecord, records: IssueRecord[]) {
  const offer = purchase(issue);
  if (!offer || !["decision", "review"].includes(issue.status)) return [];
  const matches = new Map<string, { key: string; title: string; amount: number }>();
  const account = offer.account.trim().toLowerCase();
  for (const other of records) {
    if (other.key === issue.key || other.company !== issue.company || issue.project_key !== other.project_key ||
       !["review", "decision"].includes(other.status) || matches.has(other.key)) continue;
    const related = purchase(other);
    if (related?.currency !== offer.currency || related.account.trim().toLowerCase() !== account) continue;
    matches.set(other.key, { key: other.key, title: other.title, amount: total(related) });
  }
  return [...matches.values()];
}

export function supplierRevision(issue: IssueRecord): Offer | undefined {
  const previous = purchase(issue);
  const incoming = issue.custom_fields.supplier_revision as (Omit<Offer, "account"> & { replaces: string }) | undefined;
  if (!previous || !incoming || incoming.replaces !== previous.quote || incoming.supplier !== previous.supplier ||
    incoming.currency !== previous.currency || incoming.quote === previous.quote) return;
  const { supplier, quote, currency, price_cents, extras_cents, terms } = incoming;
  const proposal = { supplier, quote, currency, price_cents, extras_cents, terms, account: previous.account };
  if (!offerError(proposal, issue.description)) return proposal;
}
