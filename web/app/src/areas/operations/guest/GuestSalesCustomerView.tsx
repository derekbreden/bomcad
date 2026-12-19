import { useEffect, useState } from "react";
import { Check, CheckCircle2, Copy, MessageSquare } from "lucide-react";
import { readWorkLink } from "../../../kept/link";
import { latestRevision } from "../../../kept/work";
import { formatShortDate, todayIsoDate } from "../../../lib/format";
import { salesCopyBody, salesCopyHeading, type SalesCustomerCopy } from "../SalesCustomerCopy";
import { CustomerPdfActions } from "./CustomerPdfActions";
import { guestCustomerCopy, paperPdf, salesPaper } from "./guestSalesCopy";
import {
  formatSalesAmount, guestSaleTotals, salesKinds,
  type GuestSalesKind, type GuestSalesRecord, type GuestSalesRevision,
} from "./guestSalesRecord";

interface Acceptance {
  by: string;
  date: string;
  note: string;
}

function useCustomerPdf(record?: GuestSalesRecord, revision?: GuestSalesRevision) {
  const [state, setState] = useState<{ key: string; copy?: SalesCustomerCopy; file?: File; failed?: boolean }>();
  const key = record && revision ? `${record.id}:${revision.revision}` : "";
  useEffect(() => {
    if (!record || !revision) return;
    let live = true;
    void (async () => {
      try {
        const made = await salesPaper(record, revision);
        if (!live) return;
        setState({ key, copy: made.copy });
        const pdf = await paperPdf(made);
        if (live) setState({ key, copy: made.copy, file: new File([pdf], made.filename, { type: "application/pdf" }) });
      } catch {
        if (live) setState({ key, copy: guestCustomerCopy(record, revision), failed: true });
      }
    })();
    return () => { live = false; };
  }, [key, record, revision]);
  return state?.key === key ? state : undefined;
}

/**
 * The customer-facing view of a shared estimate or invoice link: what the work covers, the total,
 * accepting or asking a question, and keeping a PDF copy, without exposing seller edit tools.
 */
export function GuestSalesCustomerView({ href, fallbackKind, onOpenSeller, onOpenBlank, onLoaded }: {
  href: string;
  fallbackKind: GuestSalesKind;
  onOpenSeller: (record: GuestSalesRecord) => void;
  onOpenBlank: () => void;
  onLoaded?: (record?: GuestSalesRecord) => void;
}) {
  const [loaded, setLoaded] = useState<{ ready: boolean; record?: GuestSalesRecord }>({ ready: false });
  const [panel, setPanel] = useState<"none" | "accept" | "question">("none");
  const [responder, setResponder] = useState("");
  const [acceptNote, setAcceptNote] = useState("");
  const [accepted, setAccepted] = useState<Acceptance>();
  const [question, setQuestion] = useState("");
  const [copiedMessage, setCopiedMessage] = useState<string>();
  const [manualMessage, setManualMessage] = useState<string>();
  const [pdfError, setPdfError] = useState("");

  useEffect(() => {
    let live = true;
    void readWorkLink(href, salesKinds).then(record => {
      if (!live) return;
      setLoaded({ ready: true, record });
      if (record) setResponder((latestRevision(record)?.fields ?? record.draft).customer);
      onLoaded?.(record);
    });
    return () => { live = false; };
  }, [href, onLoaded]);

  const record = loaded.record;
  const revision: GuestSalesRevision | undefined = record
    ? (latestRevision(record) ?? { revision: 1, savedAt: record.updatedAt, fields: record.draft })
    : undefined;
  const pdf = useCustomerPdf(record, revision);

  if (!loaded.ready) {
    return <p className="tool-opening" role="status">
      {fallbackKind === "invoice" ? "Opening invoice…" : "Opening estimate…"}
    </p>;
  }
  if (!record || !revision) {
    return <section className="guest-sales gs-customer-view" aria-label="Shared document">
      <p className="gs-issue" role="alert">This link couldn’t be opened. Ask for the PDF or a new link.</p>
      <button type="button" className="btn" onClick={onOpenBlank}>
        Start a new {fallbackKind}
      </button>
    </section>;
  }

  const copy = guestCustomerCopy(record, revision);
  const amounts = guestSaleTotals(revision.fields);
  const totalDisplay = formatSalesAmount(amounts.total);
  const isEstimate = record.kind === "estimate";
  const heading = salesCopyHeading(copy);
  const totalLabel = copy.totals?.at(-1)?.label ?? (isEstimate ? "Estimate total" : "Total due");

  const copyReply = async (message: string, label: string) => {
    setManualMessage(undefined);
    try {
      await navigator.clipboard.writeText(message);
      setCopiedMessage(label);
    } catch {
      setManualMessage(message);
    }
  };

  const acceptMessage = accepted
    ? [
        `Hi ${copy.seller}, I accept ${heading}${copy.job ? ` for ${copy.job}` : ""} (${totalDisplay}).`,
        accepted.note ? `Note: ${accepted.note}` : "",
        `— ${accepted.by} (${formatShortDate(accepted.date, true)})`,
      ].filter(Boolean).join("\n")
    : "";

  const questionMessage = [
    `Hi ${copy.seller}, I have a question about ${heading}${copy.job ? ` (${copy.job} · ${totalDisplay})` : ` (${totalDisplay})`}:`,
    question.trim(),
  ].filter(Boolean).join("\n\n");

  return <section className="guest-sales gs-customer-view" aria-label={`${copy.label} from ${copy.seller}`}>
    <div className="sq-review">
      <article className="sq-paper customer-copy" aria-label={`Customer ${record.kind}`}
        dangerouslySetInnerHTML={{ __html: salesCopyBody(copy) }} />
      <aside className="sq-summary gs-customer-panel">
        <div className="gs-customer-total">
          <span className="gs-customer-label">{totalLabel}</span>
          <strong className="sq-total">{totalDisplay}</strong>
          {copy.dueDate && <span className="gs-customer-meta">
            {isEstimate ? "Valid through " : "Due "}{formatShortDate(copy.dueDate, true)}
          </span>}
        </div>

        {isEstimate && !accepted && panel === "none" && <div className="gs-customer-actions">
          <button type="button" className="btn btn-primary" onClick={() => {
            setCopiedMessage(undefined);
            setManualMessage(undefined);
            setPanel("accept");
          }}>
            <Check size={15} /> Accept estimate
          </button>
          <button type="button" className="btn" onClick={() => {
            setCopiedMessage(undefined);
            setManualMessage(undefined);
            setPanel("question");
          }}>
            <MessageSquare size={15} /> Ask a question
          </button>
        </div>}

        {isEstimate && !accepted && panel === "accept" && <form className="gs-customer-form" onSubmit={event => {
          event.preventDefault();
          const by = responder.trim() || copy.customer;
          setAccepted({ by, date: todayIsoDate(), note: acceptNote.trim() });
          setPanel("none");
          setCopiedMessage(undefined);
          setManualMessage(undefined);
        }}>
          <label className="sq-field">Your name
            <input className="input" value={responder} required onChange={event => setResponder(event.target.value)} />
          </label>
          <label className="sq-field">Note for {copy.seller} (optional)
            <input className="input" placeholder="Preferred date, PO number, or access notes" value={acceptNote}
              onChange={event => setAcceptNote(event.target.value)} />
          </label>
          <div className="gs-customer-form-actions">
            <button type="submit" className="btn btn-primary">Confirm acceptance</button>
            <button type="button" className="btn" onClick={() => setPanel("none")}>Cancel</button>
          </div>
        </form>}

        {isEstimate && accepted && <div className="gs-customer-accepted" role="status">
          <div className="gs-customer-accepted-head">
            <CheckCircle2 size={17} aria-hidden="true" />
            <strong>Estimate accepted</strong>
          </div>
          <p>{accepted.by} · {formatShortDate(accepted.date, true)}</p>
          {accepted.note && <p className="gs-customer-note">{accepted.note}</p>}
          <div className="gs-customer-actions">
            <button type="button" className="btn btn-primary" onClick={() => void copyReply(acceptMessage, "reply")}>
              {copiedMessage === "reply" ? <><Check size={15} /> Reply copied</> : <><Copy size={15} /> Copy reply for {copy.seller}</>}
            </button>
          </div>
        </div>}

        {!isEstimate && panel === "none" && <div className="gs-customer-actions">
          <button type="button" className="btn" onClick={() => {
            setCopiedMessage(undefined);
            setManualMessage(undefined);
            setPanel("question");
          }}>
            <MessageSquare size={15} /> Ask a question
          </button>
        </div>}

        {panel === "question" && <form className="gs-customer-form" onSubmit={event => {
          event.preventDefault();
          if (!question.trim()) return;
          void copyReply(questionMessage, "question");
        }}>
          <label className="sq-field">Question for {copy.seller}
            <textarea className="input" rows={3} required autoFocus placeholder="Ask about scope, timing, or materials…"
              value={question} onChange={event => {
                setQuestion(event.target.value);
                setCopiedMessage(undefined);
              }} />
          </label>
          <div className="gs-customer-form-actions">
            <button type="submit" className="btn btn-primary" disabled={!question.trim()}>
              {copiedMessage === "question" ? <><Check size={15} /> Question copied</> : <><Copy size={15} /> Copy question</>}
            </button>
            <button type="button" className="btn" onClick={() => { setPanel("none"); setManualMessage(undefined); }}>Close</button>
          </div>
        </form>}

        {manualMessage && <label className="sq-field">Select and copy this message for {copy.seller}
          <textarea className="input" rows={3} readOnly value={manualMessage} onFocus={event => event.currentTarget.select()} />
        </label>}

        <div className="gs-customer-docs">
          <CustomerPdfActions file={pdf?.file} failed={pdf?.failed} copies={[pdf?.copy ?? copy]}
            primary={!isEstimate} onIssue={setPdfError} />
        </div>
        {pdfError && <p className="gs-issue" role="alert">{pdfError}</p>}

        <div className="gs-customer-footer">
          <button type="button" className="btn-link gs-seller-switch" onClick={() => onOpenSeller(record)}>
            Are you {copy.seller}? Open seller copy
          </button>
        </div>
      </aside>
    </div>
  </section>;
}
