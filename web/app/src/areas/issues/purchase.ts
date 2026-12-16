import type { IssueRecord, PurchaseBudget, TransitionIssueRequest } from "../../api/issuesClient";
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

export function recordPurchase(issue: IssueRecord, request: TransitionIssueRequest, by: string, at: string, available: number | null) {
  const offer = purchase(issue);
  const balance = request.budget_available_cents ?? null;
  const action = request.action;
  if (balance !== null && !(offer && ["Verify budget", "Approve purchase"].includes(action))) {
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
  if (action === "Approve purchase" || action === "Verify budget" && available !== null) {
    if (available === null || available < total(offer)) {
      throw new Error("There is no longer enough available in this budget. Review the commitments.");
    }
    if (balance !== null && balance !== available) throw new Error("The available amount changed. Review the budget before signing.");
  }
  const revision = (last?.revision ?? 0) + Number(action === "Submit request");
  const entry: PurchaseEntry = {
    action, by, actorId: by, at, note: request.comment?.trim() ?? "", revision, title: issue.title,
    purpose: issue.description, balance: action === "Approve purchase" ? available : balance, offer: structuredClone(offer),
  };
  issue.custom_fields.purchase_log = [...steps, entry];
}

export function currentApproval(issue: IssueRecord) {
  const entry = signedSteps(issue).at(-1);
  return entry?.action === "Approve purchase" && issue.resolution === "approved" && issue.status === "decided" &&
    matches(entry.offer, purchase(issue)) && entry.title === issue.title && entry.purpose === issue.description ? entry : null;
}

export function budgetId(offer: Pick<Offer, "account" | "currency">) {
  return offer.currency + "/" + offer.account.trim().split(/\s+/).join(" ").toLowerCase();
}

export function budgetFor(budgets: PurchaseBudget[] | undefined, offer: Offer | undefined) {
  return offer ? budgets?.find(b => budgetId(b) === budgetId(offer)) : undefined;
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
