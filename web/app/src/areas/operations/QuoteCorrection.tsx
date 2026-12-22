import { ArrowRight } from "lucide-react";
import { formatMoney, formatShortDate } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { useAppState } from "../../state/AppStateContext";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { dimension } from "../engineering/ModelSpacing";
import { clampCenters } from "../engineering/monitorLayout";
import { needsRevision, reviewEntries, reviewStatus } from "../issues/engineeringReview";
import { requestedShipDate, studyOf } from "./SalesStudy";
import { quoteStage, salesQuoteLabel } from "./SalesQuotes";
import type { UnifiedQuoteRow } from "./SalesQuoteModel";
import type { Correction } from "./quoteCorrections";
import "./quoteCorrection.css";

const date = (text?: string) => text ? formatShortDate(text, true) : "Open";

function geometry(study: QuoteStudy) {
  const l = study.evidence?.layout;
  return l ? [l.pair && Number((clampCenters + l.move.distance).toFixed(3)) + " mm centers", dimension(l.gap)].filter(Boolean).join(" · ") : "";
}

export interface PriorTerms {
  id: string;
  revision: number;
  customerName: string;
  statusLabel: string;
  accepted: boolean;
  customerPo?: string;
  unitPrice: string;
  totalDisplay: string;
  shipDate?: string;
  validUntil?: string;
  study: QuoteStudy;
}

export interface QuoteRevisionSummary {
  revision: number;
  valid_until?: string | null;
  grand_total?: string | null;
  accepted_at?: string | null;
  customer_po?: string | null;
  lines?: Array<{ unit_price: string; configuration_json?: Record<string, unknown> | null }>;
  study?: QuoteStudy | null;
}

export function priorFromQuote(quote: UnifiedQuoteRow): PriorTerms | undefined {
  const study = studyOf(quote);
  if (!study || !quote.lines[0]) return;
  return {
    id: quote.id,
    revision: quote.revision,
    customerName: quote.customerName,
    statusLabel: salesQuoteLabel(quote),
    accepted: quoteStage(quote) === "accepted",
    customerPo: quote.customerPo,
    unitPrice: quote.lines[0].unit_price,
    totalDisplay: quote.totalDisplay,
    shipDate: requestedShipDate(quote),
    validUntil: quote.validUntil,
    study,
  };
}

export function priorFromRevision(quote: UnifiedQuoteRow, rev: QuoteRevisionSummary): PriorTerms | undefined {
  const study = rev.study ?? (rev.lines?.[0]?.configuration_json?.study as QuoteStudy | undefined);
  if (!study?.partId || !study.toRevision || !rev.lines?.[0]) return;
  const rawShip = rev.lines[0].configuration_json?.requested_ship_date;
  const shipDate = typeof rawShip === "string" && /^\d{4}-\d\d-\d\d$/.test(rawShip) ? rawShip : undefined;
  return {
    id: quote.id,
    revision: rev.revision,
    customerName: quote.customerName,
    statusLabel: rev.accepted_at ? "Accepted" : "Revised",
    accepted: Boolean(rev.accepted_at),
    customerPo: rev.customer_po ?? undefined,
    unitPrice: rev.lines[0].unit_price,
    totalDisplay: rev.grand_total != null ? formatMoney(rev.grand_total, quote.currency) : "—",
    shipDate,
    validUntil: rev.valid_until ?? undefined,
    study,
  };
}

interface Terms {
  prior: PriorTerms;
  quote?: UnifiedQuoteRow;
  revised: QuoteStudy;
  total: string;
  price: string;
  shipDate: string;
  validUntil: string;
}

export function CorrectionTerms({ prior, quote, revised, price, total, shipDate, validUntil }: Terms) {
  const old = prior.study;
  const nextRevision = quote?.revision ?? prior.revision + 1;
  const accepted = quote && ["accepted", "converted"].includes(quoteStage(quote));
  const changes = [
    ["Revision", old.toRevision, revised.toRevision],
    ["Layout", geometry(old), geometry(revised)],
    ["Quantity", old.quantity + " " + old.unit, revised.quantity + " " + revised.unit],
    ["Unit price", formatMoney(prior.unitPrice, quote?.currency), price],
    ["Total", prior.totalDisplay, total],
    ["Ship date", date(prior.shipDate), date(shipDate)],
    ["Valid until", date(prior.validUntil), date(validUntil)],
  ];
  return <section className="sq-correction" aria-label="Compare quote terms">
    <h2>Customer terms · {prior.customerName}</h2>
    <table><thead><tr><th>Terms</th><th>Revision {prior.revision} · {prior.statusLabel}</th><th>Revision {nextRevision} · {revised.ticketId}</th></tr></thead>
      <tbody>{changes.filter(([,a,b]) => a || b).map(([label,a,b]) =>
        <tr key={label}><th>{label}</th><td>{a || "—"}</td><td className={a === b ? "" : "sq-updated"}>{b || "—"}</td></tr>)}</tbody>
    </table>
    {prior.accepted && <small>{prior.customerPo || "Customer acceptance"} stays with Revision {prior.revision}.{" "}
      {accepted ? `Customer accepted Revision ${nextRevision}${quote.customerPo ? " · " + quote.customerPo : ""}` :
        `Revision ${nextRevision} needs its own acceptance.`}</small>}
  </section>;
}

export function QuoteCorrection({ quote, change, onCorrect }: {
  quote: UnifiedQuoteRow; change: Correction; onCorrect?: (study: QuoteStudy) => void;
}) {
  const { navigate } = useAppState();
  const { latest, original, draft } = change;
  const first = studyOf(quote);
  const note = reviewEntries(needsRevision(latest) ? latest : original).at(-1);
  const open = () => {
    emitNavHints({ "bomcad.issues.focusProjectKey": latest.project_key, "bomcad.issues.focusIssueKey": latest.key });
    navigate("work.issues");
  };
  return <section className="sq-correction" aria-label="Engineering follow-up">
    <div className="sq-document-bar">
      <h2>{draft ? "Correction approved" : "Order on hold"}</h2>
      <button type="button" className="btn-link" onClick={open}>{latest.key} · {reviewStatus(latest)}</button>
    </div>
    {draft && <strong>{["Rev " + draft.toRevision, geometry(draft)].filter(Boolean).join(" · ")}</strong>}
    {note && <p><strong>{note.by}</strong> · {note.note}</p>}
    {quoteStage(quote) === "accepted" && <small>Customer accepted {quote.id}{first && " · Rev " + first.toRevision}
      {quote.customerPo && " · " + quote.customerPo} · {quote.totalDisplay}</small>}
    {draft && onCorrect ? <button type="button" className="btn btn-primary" onClick={() => onCorrect(draft)}>
      Review corrected quote <ArrowRight size={14}/></button> :
      <button type="button" className="btn" onClick={open}>Open {latest.key} in Tickets <ArrowRight size={14}/></button>}
  </section>;
}
