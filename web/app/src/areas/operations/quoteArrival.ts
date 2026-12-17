import type { QuoteLineRecord } from "../../types/domain";
import { formatShortDate } from "../../lib/format";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { changeIdentity, reviewEntries, reviewedStudy } from "../issues/engineeringReview";
import { quoteStudies, type MachiningQuoteFields } from "./machiningQuotes";

/**
 * How a machining quote becomes a company's quote: a draft for its customer with every quantity
 * it offered, each batch's change study and drawing moved into that company and plant, and the
 * engineering review asked for again there with the decisions it already had.
 */

interface Place { tenant: string; company: string; plant: string }

/** A study in the company it arrives in. Orders and reviews it named belong to the company it came from. */
function moved(study: QuoteStudy, at: Place): QuoteStudy {
  const evidence = study.evidence && { ...study.evidence, workOrders: [], salesOrders: [], revisionOf: undefined, repeatRequest: undefined };
  return { ...study, tenant: at.tenant, company: at.company, plant: at.plant, ticketId: undefined, ...(evidence && { evidence }) };
}

function placed(line: QuoteLineRecord, at: Place): QuoteLineRecord {
  const study = line.configuration_json?.study as QuoteStudy | undefined;
  return {
    ...line,
    ...(line.configured_routing_json && { configured_routing_json: { ...line.configured_routing_json, plant: at.plant } }),
    ...(study && { configuration_json: { ...line.configuration_json, study: moved(study, at) } }),
  };
}

/** The quote as the company saves it, for the customer it has there. Choices the customer made are recorded there again. */
export function quoteRequest({ quote }: MachiningQuoteFields, at: Place & { customer: string }) {
  const options = (quote.qty_options ?? []).flatMap(option => option.batch
    ? [{ ...option, selected: false, batch: placed(option.batch, at) }] : []);
  return {
    id: quote.id, company: at.company, customer_id: at.customer, title: String(quote.title ?? ""),
    quote_date: typeof quote.quote_date === "string" ? quote.quote_date : undefined,
    valid_until: typeof quote.valid_until === "string" ? quote.valid_until : undefined,
    mode: options.length ? "mutually_exclusive_qty_breaks" : "standard_lines",
    lines: options.length ? [] : quote.lines.map(line => placed(line, at)),
    qty_options: options,
    ...(typeof quote.notes === "string" && quote.notes.trim() && { notes: quote.notes }),
  };
}

/** The study the review was asked about, moved into the company, or undefined when the quote had no review. */
export function reviewStudy(fields: MachiningQuoteFields, at: Place) {
  const reviewed = fields.review && reviewedStudy(fields.review.detail.issue);
  if (!reviewed) return;
  const studies = quoteStudies(fields.quote);
  const study = studies.find(candidate => changeIdentity(candidate) === changeIdentity(reviewed)) ?? studies[0];
  return study && moved(study, at);
}

/** The decisions the review already had, one to a line, for the review the company asks for again. */
export function reviewDecisions(fields: MachiningQuoteFields) {
  if (!fields.review) return "";
  return reviewEntries(fields.review.detail.issue).map(entry => [entry.action, entry.by,
    formatShortDate(entry.at.slice(0, 10), true)].filter(Boolean).join(" · ") + (entry.note ? ": " + entry.note : "")).join("\n");
}
