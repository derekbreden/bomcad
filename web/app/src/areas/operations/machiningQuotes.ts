import type { QueryClient } from "@tanstack/react-query";
import type { IssueDetail, IssueProject } from "../../api/issuesClient";
import { declareKind, type KeptWork } from "../../kept/work";
import { inBrowserSample } from "../../lib/browserSample";
import { sampleCompanies } from "../../lib/studios";
import type { CustomerRecord, QuoteLineRecord } from "../../types/domain";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { isReviewWorkflow, reviewedStudy } from "../issues/engineeringReview";

/**
 * A machining quote as kept work: a quote priced in the browser sample's machine shop, with the
 * change study and drawing its lines carry, the customer it is for, and its engineering review
 * once it was sent. The quote keeps its own number; the kept record has another.
 */

export const machiningCompany = sampleCompanies.hardware_d2c;
const { slug, code } = machiningCompany;
export const machiningQuotesKey = ["sales-quotes", slug, code];
const customersKey = ["master-customers-cpq", slug];

export type SampleQuote = Record<string, unknown> & {
  id: string;
  company: string;
  customer_id: string;
  status: string;
  lines: QuoteLineRecord[];
  qty_options?: { batch?: QuoteLineRecord | null }[];
};

export interface QuoteReview {
  project: IssueProject;
  detail: IssueDetail;
}

export interface MachiningQuoteFields {
  quote: SampleQuote;
  customer: CustomerRecord;
  review?: QuoteReview;
}

export type MachiningQuote = KeptWork<MachiningQuoteFields>;

function object(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
}
const text = (value: unknown): value is string => typeof value === "string" && !!value.trim();

/** Every change study the quote carries: its lines first, then each quantity it offers. */
export function quoteStudies(quote: Record<string, unknown>): QuoteStudy[] {
  const lines = [
    ...Array.isArray(quote.lines) ? quote.lines : [],
    ...Array.isArray(quote.qty_options) ? quote.qty_options.map(option => object(option)?.batch) : [],
  ];
  return lines.flatMap(line => {
    const study = object(object(object(line)?.configuration_json)?.study) as QuoteStudy | undefined;
    return study && object(study.evidence)?.plate && study.company === code && text(study.partId) ? [study] : [];
  });
}

/** Whether a sample quote is a machining quote: priced from a drawing in the machine shop. */
export const isMachiningQuote = (quote: Record<string, unknown>) =>
  quote.company === code && quoteStudies(quote).length > 0;

function review(value: unknown, quote: SampleQuote): QuoteReview | undefined {
  const saved = object(value);
  const project = object(saved?.project) as IssueProject | undefined;
  const detail = object(saved?.detail) as IssueDetail | undefined;
  const issue = object(detail?.issue);
  const workflow = object(project?.workflow);
  if (!project || !detail || !issue || !text(project.key) || project.company !== code || !workflow
    || !Array.isArray(workflow.statuses) || !Array.isArray(workflow.transitions) || !isReviewWorkflow(project.workflow)
    || !Number.isSafeInteger(project.next_issue_number)
    || !text(issue.key) || issue.project_key !== project.key || issue.company !== code || !object(issue.custom_fields)
    || !Array.isArray(detail.links) || !Array.isArray(detail.comments) || !Array.isArray(detail.activity)) return;
  const studied = reviewedStudy(detail.issue);
  if (!studied || !quoteStudies(quote).some(study => study.partId === studied.partId)) return;
  return { project, detail };
}

/** The quote a stored or carried value holds, or undefined when any part of it doesn't fit. */
export function machiningFields(value: unknown): MachiningQuoteFields | undefined {
  const fields = object(value);
  const quote = object(fields?.quote) as SampleQuote | undefined;
  const customer = object(fields?.customer) as CustomerRecord | undefined;
  if (!fields || !quote || !customer || !/^QT-\d+(?:-R\d+)?$/.test(String(quote.id)) || !isMachiningQuote(quote)
    || !text(quote.status) || !Array.isArray(quote.lines) || (quote.qty_options !== undefined && !Array.isArray(quote.qty_options))
    || quote.customer_id !== customer.id || customer.company !== code || !text(customer.name)) return;
  if (fields.review === undefined) return { quote, customer };
  const reviewed = review(fields.review, quote);
  return reviewed && { quote, customer, review: reviewed };
}

export const machiningQuotes = declareKind<MachiningQuoteFields>({
  name: "machining-quote", noun: "quote", prefix: "MQ", page: "try/", arena: "quotes",
  title: fields => fields.quote.id + " · " + fields.customer.name,
  fields: machiningFields, problem: () => "", revised: fields => fields,
});

/** Whether a returned review in the sample's machine shop lets the person edit a copy of its drawing. */
export function editableReturn(tenant: string, detail: IssueDetail, quoteId?: string) {
  return inBrowserSample && tenant === slug && !!quoteId && detail.issue.status === "returned"
    && !!reviewedStudy(detail.issue)?.evidence?.plate;
}

/** Where a machining quote opens in the browser sample. */
export const machiningQuoteAddress = (quote: string) =>
  "?" + new URLSearchParams({ studio: "sales", sample: slug }) + "#operations/quotes/" + encodeURIComponent(quote);

interface Customers { items: { id: string; version: number; data: CustomerRecord }[] }

/** The quote and its customer as the sample holds them now. */
export function quoteInSample(client: QueryClient, id: string) {
  const quotes = client.getQueryData<{ quotes: SampleQuote[] }>(machiningQuotesKey)
    ?? client.getQueryDefaults(machiningQuotesKey).initialData as { quotes: SampleQuote[] } | undefined;
  const quote = quotes?.quotes.find(row => row.id === id);
  const customers = client.getQueryData<Customers>(customersKey) ?? client.getQueryDefaults(customersKey).initialData as Customers;
  const customer = quote && customers?.items.find(row => row.id === quote.customer_id)?.data;
  return quote && customer && isMachiningQuote(quote) ? { quote, customer } : undefined;
}

/** Puts kept quotes and their customers back into the sample's machine shop, beside its own. */
export function restoreQuotes(client: QueryClient, kept: MachiningQuoteFields[]) {
  const customers = client.getQueryData<Customers>(customersKey) ?? client.getQueryDefaults(customersKey).initialData as Customers;
  const known = new Set(customers.items.map(row => row.id));
  const added = kept.flatMap(({ customer }) => known.has(customer.id) ? [] : (known.add(customer.id), [{ id: customer.id, version: 1, data: customer }]));
  if (added.length) client.setQueryData<Customers>(customersKey, { ...customers, items: [...customers.items, ...added] });
  client.setQueryData<{ quotes: SampleQuote[] }>(machiningQuotesKey, data => {
    const current = data ?? client.getQueryDefaults(machiningQuotesKey).initialData as { quotes: SampleQuote[] };
    const present = new Set(current.quotes.map(quote => quote.id));
    return { ...current, quotes: [...kept.flatMap(({ quote }) => present.has(quote.id) ? [] : [quote]), ...current.quotes] };
  });
}
