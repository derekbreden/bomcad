import type { QueryClient, QueryKey } from "@tanstack/react-query";
import { keepWork, keptWorkOf } from "../../kept/store";
import { newWork, readWork, sameFields, type KeptWork } from "../../kept/work";
import { reviewForStudy } from "../issues/StudyReview";
import { trialWork, workBoard } from "../issues/work";
import {
  machiningCompany, machiningFields, machiningQuotes, machiningQuotesKey, quoteInSample, quoteStudies, restoreQuotes,
  type MachiningQuote, type QuoteReview, type SampleQuote,
} from "./machiningQuotes";

/**
 * Every machining quote a person prices in the browser sample is kept on the device as it
 * changes, with its review, and comes back into the sample's machine shop on the next visit.
 */

const { slug } = machiningCompany;
/** Each quote's record as this device holds it. */
const kept = new Map<string, MachiningQuote>();
/** Each quote's record as it stands now, kept or not. */
const current = new Map<string, MachiningQuote>();
let chain: Promise<unknown> = Promise.resolve();

async function reviewOf(quote: SampleQuote): Promise<QuoteReview | undefined> {
  for (const study of quoteStudies(quote)) {
    const detail = await reviewForStudy(slug, study).catch(() => undefined);
    if (!detail) continue;
    const project = (await workBoard.listProjects(slug, true)).find(row => row.key === detail.issue.project_key);
    if (project) return { project, detail };
  }
}

/** The quote's record as the sample holds it now, kept on the device when it changed. */
export function keepMachiningQuote(client: QueryClient, id: string): Promise<MachiningQuote | undefined> {
  const next = chain.then(async () => {
    const found = quoteInSample(client, id);
    if (!found) return current.get(id);
    const review = await reviewOf(found.quote);
    const fields = machiningFields({ ...found, ...(review && { review }) });
    const previous = current.get(id);
    if (!fields || (previous && sameFields(previous.draft, fields))) return previous;
    const work = previous ? { ...previous, draft: fields, updatedAt: new Date().toISOString() } : newWork(machiningQuotes, fields);
    current.set(id, work);
    if (await keepWork(work, kept.get(id))) kept.set(id, work);
    return work;
  });
  chain = next.catch(() => undefined);
  return next;
}

const same = (key: QueryKey, other: QueryKey) => key.length === other.length && key.every((part, index) => part === other[index]);

/**
 * Brings back every machining quote this device keeps, and the one a link carried even when the
 * device couldn't keep it, then keeps each quote again whenever it or its review changes.
 */
export async function openMachiningQuotes(client: QueryClient, carried?: KeptWork<unknown>) {
  const brought = carried && readWork(carried, [machiningQuotes]);
  const stored = await keptWorkOf(machiningQuotes);
  for (const work of stored) {
    const id = work.draft.quote.id;
    if (!kept.has(id)) kept.set(id, work);
  }
  for (const work of [...(brought ? [brought] : []), ...stored]) {
    const id = work.draft.quote.id;
    if (!current.has(id)) current.set(id, kept.get(id) ?? work);
  }
  const records = [...current.values()].map(work => work.draft);
  if (records.length) {
    restoreQuotes(client, records);
    const reviews = records.flatMap(({ review }) => review ? [review] : []);
    if (reviews.length) {
      const board = await trialWork(slug);
      for (const key of new Set(reviews.map(({ project }) => project.key))) {
        const project = reviews.filter(review => review.project.key === key)
          .reduce((latest, review) => review.project.next_issue_number > latest.next_issue_number ? review.project : latest,
            reviews.find(review => review.project.key === key)!.project);
        board.restoreReviews(project, reviews.filter(review => review.project.key === key).map(({ detail }) => detail));
      }
    }
  }

  let pending = false;
  client.getQueryCache().subscribe(event => {
    if (event.type !== "updated" || event.action.type !== "success" || pending) return;
    const key = event.query.queryKey;
    if (!same(key, machiningQuotesKey) && !(["issues", "issues-detail"].includes(String(key[0])) && key[1] === slug)) return;
    pending = true;
    queueMicrotask(() => {
      pending = false;
      const quotes = client.getQueryData<{ quotes: SampleQuote[] }>(machiningQuotesKey)?.quotes ?? [];
      for (const quote of quotes) if (quoteStudies(quote).length) void keepMachiningQuote(client, quote.id);
    });
  });
}
