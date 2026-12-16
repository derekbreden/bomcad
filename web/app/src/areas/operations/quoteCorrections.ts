import { useQueries } from "@tanstack/react-query";
import type { IssueRecord } from "../../api/issuesClient";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { assemblyReviews, reviewForStudy } from "../issues/StudyReview";
import { approvedChange, needsRevision, priorProposal, reviewedStudy, reviewMatches } from "../issues/engineeringReview";
import { studyOf } from "./SalesStudy";
import type { UnifiedQuoteRow } from "./SalesQuoteModel";

export type Correction = {
  original: IssueRecord;
  latest: IssueRecord;
  draft?: QuoteStudy;
  replacement?: UnifiedQuoteRow;
};

export function follows(quote: UnifiedQuoteRow) {
  const id = quote.lines[0]?.configuration_json?.replaces_quote_id;
  return typeof id === "string" ? id : undefined;
}

function correctionText(line: string, before: string, after: string) {
  return line.replace("Proposed revision " + before + " ·", "Proposed revision " + after + " ·");
}

export function quoteCorrection(quote: UnifiedQuoteRow, tickets: IssueRecord[], quotes: UnifiedQuoteRow[]): Correction | undefined {
  const study = studyOf(quote);
  if (!study || quote.convertedSoId || quote.status === "superseded") return;
  const original = tickets.find(i => (!study.ticketId || i.key === study.ticketId) && reviewMatches(i, study));
  if (!original || !needsRevision(original)) return;
  const revised = new Map<string, IssueRecord[]>();
  for (const ticket of tickets) {
    const parent = reviewedStudy(ticket)?.evidence?.revisionOf;
    if (parent) revised.set(parent, [...(revised.get(parent) ?? []), ticket]);
  }
  let latest = original;
  const visited = new Set<string>();
  while (needsRevision(latest)) {
    visited.add(latest.key);
    const children = revised.get(latest.key)?.filter(i => !visited.has(i.key) && priorProposal(latest, reviewedStudy(i)!));
    const next = children?.sort((a, b) => b.created_at.localeCompare(a.created_at))[0];
    if (!next) break;
    latest = next;
  }
  const changed = reviewedStudy(latest)!;
  const replacement = quotes.find(q => q.customerId === quote.customerId && follows(q) === quote.id &&
    studyOf(q)?.ticketId === latest.key && reviewMatches(latest, studyOf(q)!));
  const draft = !replacement && latest !== original && approvedChange(latest, changed) ? {
    ...changed, ticketId: latest.key, targetMargin: study.targetMargin, unitPrice: quote.lines[0].unit_price,
    description: correctionText(quote.lines[0].description, study.toRevision, changed.toRevision),
  } : undefined;
  return { original, latest, replacement, draft };
}

export function useQuoteCorrections(tenant: string, company: string, quotes: UnifiedQuoteRow[], enabled: boolean) {
  const open = enabled ? quotes.filter(q => {
    const study = studyOf(q);
    return study && !q.convertedSoId && study.tenant === tenant && study.company === company;
  }) : [];
  const parts = [...new Set(open.map(q => studyOf(q)!.partId))];
  const results = useQueries({ queries: parts.map(part => ({
    queryKey: ["issues", tenant, "assembly-reviews", part],
    queryFn: () => assemblyReviews(tenant, part), retry: false, staleTime: 0,
  })) });
  const changes = new Map<string, Correction>();
  for (const q of open) {
    const result = results[parts.indexOf(studyOf(q)!.partId)];
    if (!result.data || result.error) continue;
    const correction = quoteCorrection(q, result.data, quotes);
    if (correction) changes.set(q.id, correction);
  }
  return changes;
}

export async function checkCorrection(tenant: string, original: UnifiedQuoteRow, study: QuoteStudy) {
  const prior = studyOf(original);
  if (!prior || study.tenant !== tenant || prior.tenant !== tenant || study.company !== prior.company) {
    throw Error("Reopen this quote in the original company.");
  }
  const tickets = await assemblyReviews(tenant, study.partId);
  const current = quoteCorrection(original, tickets, []);
  const decision = current?.draft?.ticketId === study.ticketId && await reviewForStudy(tenant, study, tickets);
  if (!decision || !approvedChange(decision.issue, study)) {
    throw Error("The engineering decision changed. Reopen the original quote to check the revision.");
  }
}
