import { ImportReply, type ReplyInput } from "./buyer/BuyerCopy";
import { useState } from "react";
import { Box, Calculator, CalendarClock, ChevronRight, FilePlus2, FileSpreadsheet, Mail, Search } from "lucide-react";
import { formatShortDate } from "../../lib/format";
import { formatStatusLabel } from "../../lib/enumLabels";
import type { QuoteStart, UnifiedQuoteRow } from "./SalesQuoteModel";
import { reviewEntries } from "../issues/engineeringReview";
import type { Correction } from "./quoteCorrections";
import { EstimateRequests, type EstimateRequestScope } from "./EstimateRequests";

const starts = [
  { id: "blank", label: "Blank quote", detail: "Add items and prices", icon: FilePlus2, test: "new-quote-btn" },
  { id: "design", label: "Design", detail: "Choose a product or drawing", icon: Box, test: "sales-tab-configurator" },
  { id: "sheet", label: "Spreadsheet", detail: "Paste rows or open CSV", icon: FileSpreadsheet, test: "quote-from-sheet" },
  { id: "inquiry", label: "Customer inquiry", detail: "Start with a message", icon: Mail, test: "quote-from-inquiry" },
  { id: "tiers", label: "Quantity breaks", detail: "Price a production run", icon: Calculator, test: "quote-mode-cnc" },
] as const;

const groups = [
  { id: "all", title: "All" },
  { id: "mine", title: "My follow-ups" },
  { id: "changes", title: "Engineering changes" },
  { id: "draft", title: "Drafts" },
  { id: "sent", title: "Awaiting reply" },
  { id: "accepted", title: "Accepted" },
  { id: "converted", title: "Ordered" },
  { id: "invoiced", title: "Invoiced" },
  { id: "closed", title: "Closed" },
];

/** Where a quote stands: an order or an invoice made from it, else its lifecycle. */
export function quoteStage(quote: UnifiedQuoteRow) {
  if (quote.convertedSoId) return "converted";
  if (quote.invoiceId) return "invoiced";
  const status = quote.status.toLowerCase();
  if (status === "approved") return "accepted";
  if (["expired", "declined", "converted"].includes(status)) return "closed";
  return status;
}

export function salesQuoteLabel(quote: UnifiedQuoteRow) {
  const stage = quoteStage(quote);
  if (stage === "accepted") return "Accepted";
  if (stage === "converted") return "Ordered";
  if (stage === "invoiced") return "Invoiced";
  if (stage === "closed" && quote.status.toLowerCase() === "converted") return "Closed";
  return formatStatusLabel(quote.status);
}

function nextAction(quote: UnifiedQuoteRow, correction?: Correction) {
  if (correction) return correction.replacement ? "View correction" : correction.draft ? "Review terms" : "Check revision";
  switch (quoteStage(quote)) {
    case "draft": return "Review quote";
    case "sent": return "Record reply";
    case "accepted": return "Create order";
    case "converted": return "View order";
    default: return "View quote";
  }
}

export function SalesQuotes({ quotes, corrections, sampleDesign = "30 valves", requests, canWrite, live, loading, error, start, onOpen, onRetry, onReply }: {
  quotes: UnifiedQuoteRow[];
  corrections: Map<string, Correction>;
  sampleDesign?: string;
  requests?: EstimateRequestScope;
  canWrite: boolean;
  live: boolean;
  loading: boolean;
  error: boolean;
  start: (source: QuoteStart) => void;
  onOpen: (quote: UnifiedQuoteRow) => void;
  onRetry: () => void;
  onReply?: (input: ReplyInput) => void;
}) {
  const [group, setGroup] = useState("all");
  const [search, setSearch] = useState("");
  const [savingRequest, setSavingRequest] = useState(false);
  const query = search.trim().toLowerCase();
  function matches(q: UnifiedQuoteRow, id: string) {
    const change = corrections.get(q.id);
    if (id === "mine" || id === "changes") return !!change && !change.replacement && (id === "changes" || q.sentByMe);
    return id === "all" || quoteStage(q) === id;
  }
  function followUp(q: UnifiedQuoteRow) {
    const change = corrections.get(q.id);
    if (!change) return;
    if (change.replacement) return "Revised quote · " + change.replacement.id;
    const note = reviewEntries(change.original).at(-1);
    return [q.sentByMe && "Your follow-up", change.latest.key, change.draft ? "Correction approved" :
      change.latest !== change.original ? "Revision in review" : note?.note].filter(Boolean).join(" · ");
  }
  const filtered = quotes.filter((q) => !query || [
    q.id, q.title, q.customerName, q.convertedSoId, q.customerPo, followUp(q), ...q.lines.flatMap((l) => [l.description, l.item_id]),
  ].some((s) => s?.toLowerCase().includes(query)));
  const rows = filtered.filter((q) => matches(q, group))
    .sort((a, b) => Number(matches(b, "mine")) - Number(matches(a, "mine")) ||
      b.date.localeCompare(a.date) || b.id.localeCompare(a.id, undefined, { numeric: true }));
  return (
    <div className="sq-desk" data-testid="sales-quotes-panel">
      {canWrite && (
        <section aria-label="Start a quote" className="sq-starts">
          {requests && <button type="button" className="sq-start" onClick={() => setSavingRequest(true)}>
            <CalendarClock size={21} strokeWidth={1.7} />
            <span><strong>Save a request</strong><small>Price it later</small></span>
          </button>}
          {starts.filter((s) => live || (s.id !== "tiers" && (s.id !== "design" || sampleDesign))).map(({ id, label, detail, icon: Icon, test }) => (
            <button key={id} type="button" data-testid={test} className="sq-start" onClick={() => start(id)}>
              <Icon size={21} strokeWidth={1.7} />
              <span><strong>{!live && id === "design" ? sampleDesign : label}</strong><small>{!live && id === "design" ? "From a catalog drawing" : detail}</small></span>
            </button>
          ))}
        </section>
      )}
      <section className="sq-register" data-testid="unified-quotes-card">
        <div className="sq-register-top">
          {quotes.length > 0 && <div className="sq-filters" role="group" aria-label="Quote status">
            {groups.map(({ id, title }) => {
              const count = filtered.filter(q => matches(q, id)).length;
              if (!count && group !== id && id !== "all") return null;
              return (
                <button key={id} type="button" aria-pressed={group === id} onClick={() => setGroup(id)}>
                  {title} <span data-testid={`quote-count-${id}`}>{count}</span>
                </button>
              );
            })}
          </div>}
          {onReply && quotes.some(q => q.offerKey) && <ImportReply onOpen={onReply}/>}
          <label className="sq-search">
            <Search aria-hidden size={14} />
            <input className="input" type="search" placeholder="Find a customer, job or part" aria-label="Find a request or quote" value={search} onChange={(e) => setSearch(e.target.value)} />
          </label>
        </div>
        {requests && <EstimateRequests key={requests.tenant + "/" + requests.company} scope={requests} canWrite={canWrite}
          creating={savingRequest} onClose={() => setSavingRequest(false)} search={query} />}
        {loading ? <p className="sq-empty" role="status">Loading quotes…</p>
          : error ? <p className="sq-empty" role="alert">Couldn’t load quotes. <button type="button" className="btn-link" onClick={onRetry}>Try again</button></p>
          : !quotes.length ? <p className="cell-muted">No quotes yet</p>
          : !rows.length ? <div className="sq-empty">
            <strong>No matching quotes</strong>
            <button type="button" className="btn-link" onClick={() => { setSearch(""); setGroup("all"); }}>Clear filters</button>
          </div>
          : (
            <div className="sq-list">
              <div className="sq-row sq-labels" aria-hidden="true">
                <span>Customer and quote</span><span>Valid until</span><span>Status</span><span className="sq-money">Amount</span><span />
              </div>
              {rows.map((q) => (
                <button type="button" className="sq-row sq-record" key={q.id} data-testid={`quote-row-${q.id}`} onClick={() => onOpen(q)}>
                  <span className="sq-subject"><strong>{q.customerName}</strong><small>{q.id} · {q.title}</small>
                    {corrections.has(q.id) && <span className="sq-return">{followUp(q)}</span>}
                  </span>
                  <span className="sq-valid">{q.validUntil ? formatShortDate(q.validUntil, true) : "—"}</span>
                  <span className={`sq-status is-${quoteStage(q)}`} data-testid={`quote-status-${q.id}`}>{salesQuoteLabel(q)}</span>
                  <strong className="sq-money">{q.totalDisplay}</strong>
                  <span className="sq-next">{canWrite ? nextAction(q, corrections.get(q.id)) : "View quote"} <ChevronRight size={14} /></span>
                </button>
              ))}
            </div>
          )}
      </section>
    </div>
  );
}
