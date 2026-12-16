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

interface Terms {
  original: UnifiedQuoteRow;
  quote?: UnifiedQuoteRow;
  revised: QuoteStudy;
  total: string;
  price: string;
  shipDate: string;
  validUntil: string;
}

export function CorrectionTerms({ original, quote, revised, price, total, shipDate, validUntil }: Terms) {
  const old = studyOf(original)!;
  const accepted = quote && ["accepted", "converted"].includes(quoteStage(quote));
  const changes = [
    ["Revision", old.toRevision, revised.toRevision],
    ["Layout", geometry(old), geometry(revised)],
    ["Quantity", old.quantity + " " + old.unit, revised.quantity + " " + revised.unit],
    ["Unit price", formatMoney(original.lines[0].unit_price), price],
    ["Total", original.totalDisplay, total],
    ["Ship date", date(requestedShipDate(original)), date(shipDate)],
    ["Valid until", date(original.validUntil), date(validUntil)],
  ];
  return <section className="sq-correction" aria-label="Compare quote terms">
    <h2>Customer terms · {original.customerName}</h2>
    <table><thead><tr><th>Terms</th><th>{original.id} · {salesQuoteLabel(original)}</th><th>{quote?.id || "New offer"} · {revised.ticketId}</th></tr></thead>
      <tbody>{changes.filter(([,a,b]) => a || b).map(([label,a,b]) =>
        <tr key={label}><th>{label}</th><td>{a || "—"}</td><td className={a === b ? "" : "sq-updated"}>{b || "—"}</td></tr>)}</tbody>
    </table>
    {quoteStage(original) === "accepted" && <small>{original.customerPo || "Customer acceptance"} stays with {original.id}.{" "}
      {accepted ? "Customer accepted " + quote.id + (quote.customerPo ? " · " + quote.customerPo : "") :
        "The new offer needs its own acceptance."}</small>}
  </section>;
}

export function QuoteCorrection({ quote, change, onCorrect, onOpen }: {
  quote: UnifiedQuoteRow; change: Correction; onCorrect?: (study: QuoteStudy) => void; onOpen: (id: string) => void;
}) {
  const { navigate } = useAppState();
  const { latest, original, replacement, draft } = change;
  const revision = draft ?? studyOf(replacement);
  const first = studyOf(quote);
  const note = reviewEntries(needsRevision(latest) ? latest : original).at(-1);
  const open = () => {
    emitNavHints({ "bomcad.issues.focusProjectKey": latest.project_key, "bomcad.issues.focusIssueKey": latest.key });
    navigate("work.issues");
  };
  return <section className="sq-correction" aria-label="Engineering follow-up">
    <div className="sq-document-bar">
      <h2>{replacement ? "Revised quote" : draft ? "Correction approved" : "Order on hold"}</h2>
      <button type="button" className="btn-link" onClick={open}>{latest.key} · {reviewStatus(latest)}</button>
    </div>
    {revision && <strong>{["Rev " + revision.toRevision, geometry(revision)].filter(Boolean).join(" · ")}</strong>}
    {note && <p><strong>{note.by}</strong> · {note.note}</p>}
    {quoteStage(quote) === "accepted" && <small>Customer accepted {quote.id}{first && " · Rev " + first.toRevision}
      {quote.customerPo && " · " + quote.customerPo} · {quote.totalDisplay}</small>}
    {replacement ? <button type="button" className="btn" onClick={() => onOpen(replacement.id)}>
      Open {replacement.id} · {salesQuoteLabel(replacement)} <ArrowRight size={14}/></button> :
      draft && onCorrect ? <button type="button" className="btn btn-primary" onClick={() => onCorrect(draft)}>
        Review corrected quote <ArrowRight size={14}/></button> :
      <button type="button" className="btn" onClick={open}>Open {latest.key} in Tickets <ArrowRight size={14}/></button>}
  </section>;
}
