import { MachineSummary } from "../engineering/MachiningFields";
import { PlateLink } from "../engineering/plate/PlateFiles";
import { BuyerCopy, ImportReply, type ReplyInput } from "./buyer/BuyerCopy";
import { buyerDocument } from "./buyer/document";
import { portable } from "./buyer/offer";
import { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowRight, Check, Download, FileText, History, Mail, Printer, Share2 } from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { formatMoney, formatShortDate, todayIsoDate, triggerBlobDownload } from "../../lib/format";
import { printDocument } from "../../lib/printDocument";
import { nonStock, type UnifiedQuoteRow } from "./SalesQuoteModel";
import { SourceOrder } from "./PreviousOrder";
import { DeliveryCheck } from "./DeliveryCheck";
import { quoteStudyWithCosts, requiredParts, requestedShipDate, studyOf } from "./SalesStudy";
import { prepareReviewInBom, StudyReview, useStudyDecision } from "../issues/StudyReview";
import { editableReturn, machiningCompany, quoteStudies } from "./machiningQuotes";
import { ShopCopy } from "./ShopCopy";
import { useAppState } from "../../state/AppStateContext";
import { quoteStage, salesQuoteLabel } from "./SalesQuotes";
import { OptionDelivery, QuotedChoices } from "./BatchOffer";
import { quoteDraft, sampleQuoteDocument } from "./SalesQuoteDocument";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { approvedChange, reviewMatches } from "../issues/engineeringReview";
import type { Correction } from "./quoteCorrections";
import { CorrectionTerms, QuoteCorrection, priorFromRevision, type PriorTerms, type QuoteRevisionSummary } from "./QuoteCorrection";
import { workspaceSalesCopy } from "../books/workspaceSalesCopy";
import { WorkspaceServiceSale } from "./WorkspaceServiceSale";
import { savedServiceSalePdf } from "./guest/guestSalesCopy";
import type { GuestSalesRecord } from "./guest/guestSalesRecord";
import { billsAsService, invoiceForQuote } from "../books/quoteInvoice";

type RecordAction = "send" | "accept" | "expire";
interface ReviewProps {
  tenant: string;
  company: string;
  seller: string;
  quote: UnifiedQuoteRow;
  correction?: Correction;
  onCorrect: (study: QuoteStudy) => void;
  email: string;
  live: boolean;
  canWrite: boolean;
  canRevise: boolean;
  canReviseEstimate: boolean;
  canOrder: boolean;
  /** Whether the person may post the invoice for a quote's service work. */
  canInvoice: boolean;
  /** A service company's quotes print as estimates. */
  serviceCompany?: boolean;
  canCreateItem: boolean;
  kinds?: ReadonlyMap<string, string>;
  busy: boolean;
  onRecord: (action: RecordAction, email?: string, notes?: string, quantity?: string, acceptedOn?: string) => Promise<boolean>;
  onOrder: (plant: string, reference: string, date?: string) => void;
  plants: {id: string; name: string}[];
  onCheck: (part: string, quantity: number, plant: string, byDate?: string,
    checked?: (plant: string, date: string) => void) => void;
  onOpenOrder: (id: string) => void;
  onOpenInvoice: (id: string) => void;
  onRevise: () => void;
  onHistory: () => void;
  onReply?: (input: ReplyInput) => void;
}

export function SalesQuoteReview({ tenant, company, seller, quote, correction, onCorrect, email, live, canWrite, canRevise, canReviseEstimate, canOrder, canInvoice, serviceCompany, canCreateItem, kinds, busy, onRecord, onOrder, plants, onCheck, onOpenOrder, onOpenInvoice, onRevise, onHistory, onReply }: ReviewProps) {
  const client = useQueryClient();
  const { navigate } = useAppState();
  const [channel, setChannel] = useState("");
  const [recipient, setRecipient] = useState<string | null>(null);
  const [confirm, setConfirm] = useState<RecordAction | null>(null);
  const [quantity, setQuantity] = useState("");
  const batches = quote.qtyOptions.flatMap(o => {
    const study = o.batch?.configuration_json?.study as QuoteStudy | undefined;
    return study ? [study] : [];
  });
  const accepted = quote.qtyOptions.find(o => o.selected);
  const [notes, setNotes] = useState("");
  const [acceptedOn, setAcceptedOn] = useState(todayIsoDate);
  const [reference, setReference] = useState("");
  const [selectedPlant, setSelectedPlant] = useState("");
  const [checkedDate, setCheckedDate] = useState<string>();
  const routing = quote.lines.find((line) => line.is_configured_mto)?.configured_routing_json?.plant;
  const plant = typeof routing === "string" ? routing : selectedPlant || (plants.length === 1 ? plants[0].id : "");
  const demand = requiredParts(quote);
  for (const id of demand.keys()) if (nonStock(kinds?.get(id))) demand.delete(id);
  const study = studyOf(quote);
  const decision = useStudyDecision(tenant, study);
  const revisionsQuery = useQuery({
    queryKey: ["quote-revisions", tenant, quote.id],
    queryFn: async () => (await bomcadApi.listQuoteRevisions(tenant, quote.id)) as unknown as {
      revisions: QuoteRevisionSummary[];
    },
    enabled: live && quote.revision > 1 && Boolean(study) && !correction,
    retry: false,
  });
  const priorRevision = study && !correction
    ? [...(revisionsQuery.data?.revisions ?? [])]
        .filter((r) => r.revision < quote.revision)
        .reverse()
        .map((r) => priorFromRevision(quote, r))
        .find((p): p is PriorTerms => Boolean(p && p.study.toRevision !== study.toRevision))
    : undefined;
  const held = study && quote.status.toLowerCase() === "draft" && !quote.convertedSoId &&
    decision.data && !decision.isFetching && !decision.isError && reviewMatches(decision.data.issue, study) &&
    editableReturn(tenant, decision.data, quote.id) ? decision.data.issue : undefined;
  const approved = study && decision.data && approvedChange(decision.data.issue, study) && !decision.isFetching && !decision.isError;
  const shipDate = requestedShipDate(quote);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [previewLink, setPreviewLink] = useState<{ blob: Blob; url: string }>();
  const [preview, setPreview] = useState(false);
  const [editingEstimate, setEditingEstimate] = useState<GuestSalesRecord>();
  const [invoicing, setInvoicing] = useState<GuestSalesRecord>();
  const stage = quoteStage(quote);
  const customerDocument = quote.customerDocument;
  const editable = customerDocument?.editable_copy;
  const estimate = Boolean(editable);
  const mayEditEstimate = live && estimate && canReviseEstimate && quote.customerId
    && editable?.kind === "estimate" && editable.id === quote.id
    && ["sent", "draft", "expired"].includes(stage);
  const bill = { ...quote, tax: quote.tax, document: customerDocument };
  const mayInvoice = live && canInvoice && ["draft", "sent", "accepted", "expired"].includes(stage) && !correction
    && billsAsService(bill, kinds ?? new Map());
  const browserEstimate = !live && !!quote.seller;
  const customerEstimate = estimate || browserEstimate;
  const active = live && !estimate;
  const shareable = !correction && portable(quote) && (stage === "draft" || stage === "sent");
  const address = (recipient ?? email).trim();
  const machining = !live && tenant === machiningCompany.slug
    && quoteStudies({ lines: quote.lines, qty_options: quote.qtyOptions }).length > 0;
  const doc = useQuery({
    queryKey: ["sales-quote-document", tenant, company, quote.id, quote.revision, quote.status, quote.offerKey],
    queryFn: async () => !live ? sampleQuoteDocument(quote, seller)
      : savedServiceSalePdf(editable) ?? bomcadApi.downloadSalesQuotePdf(tenant, quote.id, { company }),
    staleTime: Infinity, gcTime: 0, retry: false,
  });
  const saved = doc.data;
  const previewUrl = saved && previewLink?.blob === saved.blob ? previewLink.url : "";
  const supportsPreview = typeof URL.createObjectURL === "function";
  const previewReady = Boolean(saved && previewUrl);
  const previewUnavailable = !previewReady && (!supportsPreview || doc.isError);
  useEffect(() => {
    if (!saved || !supportsPreview) return;
    const url = URL.createObjectURL(saved.blob);
    setPreviewLink({ blob: saved.blob, url });
    return () => URL.revokeObjectURL(url);
  }, [saved, supportsPreview]);
  const file = active && saved && typeof navigator.canShare === "function"
    ? new File([saved.blob], saved.filename, { type: "application/pdf" }) : null;
  const draft = async () => {
    if (!active || !saved) return;
    try {
      setError("");
      const message = await quoteDraft(quote, address, seller, saved.blob);
      setChannel("Email");
      triggerBlobDownload(message, `${quote.id}.eml`);
      setNotice(shareable ? "Draft saved with PDF and buyer copy. Open it in your mail app." : "Email draft saved with PDF attached. Open the file in your mail app.");
    } catch (err) { setError(formatApiError(err).message); }
  };
  const share = async () => {
    if (!file) return;
    try {
      setError("");
      await navigator.share({ files: [file], title: quote.title });
      setChannel("");
    } catch (err) {
      if (!(err instanceof DOMException && err.name === "AbortError")) setError("Couldn’t share this file. Download the PDF instead.");
    }
  };
  const label = stage === "sent" ? "Awaiting reply" : salesQuoteLabel(quote);
  const canConvert = canOrder && !correction && (!batches.length || (accepted && study))
    && (!study || (approved && stage === "accepted")) && !confirm;
  const createOrder = canConvert && (
    study && !canCreateItem ? <p>A teammate who can add catalog items and create orders can start this build.</p> :
    <button type="button" className={stage === "accepted" ? "btn btn-primary" : "btn-link"}
      data-testid={`quote-award-${quote.id}`} onClick={() => onOrder(plant, reference || quote.customerPo || "", checkedDate)}>
      Create order <ArrowRight size={14}/>
    </button>
  );
  const orderQty = study && canCreateItem && createOrder
    ? accepted?.qty ?? (!quote.qtyOptions.length ? quote.lines[0]?.qty : undefined)
    : undefined;
  const steps = ["draft", "sent", "accepted", "converted"];
  const printable = !live && saved && "html" in saved ? saved : undefined;
  const sampleNote = browserEstimate ? "Keep a copy before closing the browser. The draft is temporary."
    : shareable && stage === "draft" ? "Mark the sample sent to try both sides of the reply." : machining ? "" : "This quote stays in the sample.";
  const printCopy = printable && <button type="button" className={browserEstimate ? "btn btn-primary" : "btn"} onClick={() => {
    const title = browserEstimate ? printable.filename.replace(/\.html$/, "") : undefined;
    setError(printDocument(printable.html, title) ? "" : "Download the printable file to save a copy.");
  }}><Printer size={14}/> Print or save PDF</button>;
  return (
    <div className="sq-review" data-testid={`quote-review-${quote.id}`}>
      <section className="sq-review-main">
        <div className="sq-document-bar">
          <span className={`sq-status is-${stage}`} data-testid={`quote-status-${quote.id}`}>{label}</span>
          <SourceOrder quote={quote} onOpen={onOpenOrder}/>
          {live && <button type="button" className="btn-link" onClick={onHistory}><History size={14}/> History</button>}
          {active && canRevise && !correction && ["draft", "sent", "closed"].includes(stage) && quote.status !== "converted" && (
            <button type="button" className="btn-link" data-testid={`quote-revise-${quote.id}`} onClick={onRevise}>Revise quote</button>
          )}
          {mayEditEstimate && <button type="button" className="btn-link" onClick={() => {
            setError("");
            try {
              setEditingEstimate(workspaceSalesCopy(editable));
            } catch (problem) {
              setError(formatApiError(problem).message);
            }
          }}>Revise estimate</button>}
          <button type="button" className="btn" disabled={!previewReady}
            style={previewUnavailable ? { visibility: "hidden" } : undefined} onClick={() => setPreview(!preview)}>
            <FileText size={14}/>{preview ? "View details" : live ? "Preview PDF" : "Preview document"}
          </button>
        </div>
        {study && orderQty && <div className="sq-order-handoff">
          <div>
            <strong>{orderQty} {study.unit} · {accepted ? formatMoney(accepted.totalPrice) : quote.totalDisplay}</strong>
            <small>Rev {study.toRevision} approved</small>
          </div>
          {createOrder}
        </div>}
        {correction && <QuoteCorrection quote={quote} change={correction} onCorrect={canWrite ? onCorrect : undefined}/>}
        {study && priorRevision && !correction && <CorrectionTerms prior={priorRevision} quote={quote} revised={study} price={formatMoney(quote.lines[0].unit_price, quote.currency)}
          total={quote.totalDisplay} shipDate={shipDate || ""} validUntil={quote.validUntil || ""}/>}
        {!accepted && batches.length > 0 && stage !== "closed" && stage !== "converted" &&
          <OptionDelivery key={quantity} studies={quantity ? batches.filter(b => String(b.quantity) === quantity) : batches} tenant={tenant} company={company} live={live} requested={shipDate}/>}
        {study && !correction && stage !== "closed" && stage !== "converted" && !estimate &&
          <DeliveryCheck key={quote.id} study={study} tenant={tenant} company={company} live={live}
            plant={plant || study.plant} requested={shipDate} onCheck={onCheck}/>}
        {preview && previewReady ? (
          <iframe title="Customer document" className="sq-preview" src={previewUrl}/>
        ) : (
          <div className="sq-paper">
            <div className="sq-document-id">
              <strong>{seller}</strong><span>{customerEstimate || serviceCompany ? "Estimate" : "Quote"} {quote.id}
                {quote.revision > 1 ? ` · Revision ${quote.revision}` : ""}</span>
            </div>
            <div className="sq-address">
              <div><small>Prepared for</small><h2>{quote.customerName}</h2></div>
              <dl>
                <dt>Issued</dt><dd>{formatShortDate(quote.date, true)}</dd>
                {quote.validUntil && <><dt>Valid until</dt><dd>{formatShortDate(quote.validUntil, true)}</dd></>}
                {shipDate && <><dt>Requested ship date</dt><dd>{formatShortDate(shipDate, true)}</dd></>}
              </dl>
            </div>
            {(quote.lines.length !== 1 || quote.title !== quote.lines[0].description) && <h3>{quote.title}</h3>}
            {quote.qtyOptions.length ? (
              <QuotedChoices quote={quote}/>
            ) : (
              <div className="sq-contents">
                {quote.lines.map((line) => <div key={line.line_no}>
                  <span>{line.description}<small>{line.configured_sku || line.item_id}{study && line === quote.lines[0] && " · Rev " + study.toRevision}</small></span>
                  <span>{line.qty} {line.unit} × {formatMoney(line.unit_price)}</span>
                  <strong>{formatMoney(line.line_total ?? Number(line.qty) * Number(line.unit_price))}</strong>
                </div>)}
                {customerDocument && Number(quote.tax) > 0 && <div>
                  <span>Sales tax</span><span /><strong>{formatMoney(quote.tax)}</strong>
                </div>}
                <div className="sq-sum"><span>{estimate ? "Estimate" : serviceCompany ? "Estimate before tax" : "Total before tax"}</span><strong>{quote.totalDisplay}</strong></div>
              </div>
            )}
            {quote.notes && <p className="sq-terms">{quote.notes}</p>}
          </div>
        )}
      </section>
      {editingEstimate && <WorkspaceServiceSale tenant={tenant} company={company}
        customer={{ id: quote.customerId, name: quote.customerName }}
        record={{ ...editingEstimate, draft: {
          ...editingEstimate.draft, customer: quote.customerName,
          dueDate: quote.validUntil ?? editingEstimate.draft.dueDate,
        } }} onClose={() => setEditingEstimate(undefined)} />}
      {invoicing && <WorkspaceServiceSale tenant={tenant} company={company} record={invoicing} quote={quote.id}
        customer={{ id: quote.customerId, name: quote.customerName }}
        onClose={() => setInvoicing(undefined)} onSaved={saved => onOpenInvoice(saved.id)} />}
      <aside className="sq-summary">
        {!customerEstimate && steps.includes(stage) && (
          <ol className="sq-steps">
            {["Draft", "Sent", "Accepted", "Order"].map((step, index) => (
              <li key={step} className={index <= steps.indexOf(stage) ? "reached" : ""} aria-current={index === steps.indexOf(stage) ? "step" : undefined}>{step}</li>
            ))}
          </ol>
        )}
        <h2>{correction ? "Original offer" : customerEstimate ? "Customer estimate"
          : stage === "draft" ? "Share with customer" : stage === "sent" ? "Customer reply"
            : stage === "accepted" ? study && !approved ? "Awaiting engineering" : "Ready for an order" : stage === "converted" ? "Order created" : label}</h2>
        {portable(quote) && (stage === "accepted" || stage === "converted") && (!quote.qtyOptions.length || accepted) &&
          <button type="button" className="btn" onClick={() => {
            const doc = buyerDocument(quote,seller,!live);
            triggerBlobDownload(doc.blob,doc.filename);
          }}><Download size={14}/> Download confirmation</button>}
        {quote.buyerNote && <p className="buyer-note"><span>Accepted by</span>{quote.buyerNote}{quote.customerPo && " · PO " + quote.customerPo}</p>}
        {quote.customerRequest && <p className="buyer-note"><span>Buyer’s request · private</span>{quote.customerRequest}</p>}
        {!browserEstimate && shareable && stage === "sent" && onReply && !confirm && <ImportReply quoteId={quote.id} onOpen={onReply}/>}
        {active && !correction && stage === "draft" && !confirm && <label className="sq-field">Email address
          <input className="input" type="email" value={recipient ?? email} placeholder="Optional" onChange={(e) => { setRecipient(e.target.value); setChannel("Email"); }}/>
        </label>}
        {browserEstimate && printCopy}
        {doc.isError ? <p role="alert">Couldn’t load the document. <button className="btn-link" onClick={() => void doc.refetch()}>Try again</button></p>
          : <button type="button" className={stage === "draft" && !browserEstimate ? "btn btn-primary" : "btn"} disabled={!saved}
              onClick={() => { if (saved) triggerBlobDownload(saved.blob, saved.filename); }}>
            <Download size={14} />{!saved ? "Preparing document…" : live ? "Download PDF" : browserEstimate ? "Download printable HTML" : "Download printable quote"}
          </button>}
        {!browserEstimate && shareable && !confirm && <BuyerCopy quote={quote} seller={seller} sample={!live} onMessage={() => setChannel("Message")}
          onReply={onReply && (content => onReply({content, quoteId:quote.id}))}/>}
        {active && !correction && stage === "draft" && !confirm && (
          <>
            <button type="button" className="btn" disabled={!saved} onClick={() => void draft()}><Mail size={14}/> Save email draft with PDF</button>
            {file && navigator.canShare({files: [file]}) && <button type="button" className="btn" onClick={() => void share()}><Share2 size={14}/> Share PDF…</button>}
            <small role="status">{notice || (shareable ? "Includes the PDF and buyer copy. You send it from your mail app." : "Open the draft in your mail app to send it.")}</small>
          </>
        )}
        {printable && <>
          {!browserEstimate && printCopy}
          {sampleNote && <small>{sampleNote}</small>}
        </>}
        {error && <p role="alert">{error}</p>}
        {!customerEstimate && !correction && canWrite && (stage === "draft" || stage === "sent") && (
          <div className="sq-record-action">
            {confirm ? (
              <>
                {confirm === "send" && live && <>
                  <label className="sq-field">Shared by
                    <select className="input" value={channel} onChange={event => setChannel(event.target.value)}>
                      <option value="">Unspecified</option>
                      <option>Message</option>
                      <option>Email</option>
                      <option>In person</option>
                    </select>
                  </label>
                  {channel === "Email" && <label className="sq-field">Email address
                    <input className="input" type="email" value={recipient ?? email} placeholder="Optional"
                      onChange={(e) => setRecipient(e.target.value)}/>
                  </label>}
                </>}
                {confirm === "accept" && quote.qtyOptions.length > 0 && <fieldset className="offer-pick">
                  <legend>Which quantity did they accept?</legend>
                  {quote.qtyOptions.map(o => <label key={o.qty}>
                    <input type="radio" name="accepted-batch" value={o.qty} checked={quantity === o.qty}
                      onChange={() => setQuantity(o.qty)}/>
                    {o.qty} {o.batch?.unit ?? "ea"}<strong>{formatMoney(o.totalPrice)}</strong>
                  </label>)}
                </fieldset>}
                {confirm === "accept" && <label className="sq-field">Accepted on
                  <input className="input" type="date" value={acceptedOn} min={quote.date} max={todayIsoDate()} required
                    onChange={(e) => setAcceptedOn(e.target.value)} />
                </label>}
                <label className="sq-field">{confirm === "accept" ? "Customer reference or PO" : confirm === "send" ? "Delivery details" : "Reason for closing"}
                  <input className="input" placeholder="Optional" value={notes} onChange={(e) => setNotes(e.target.value)} />
                </label>
                <button type="button" className="btn btn-primary" disabled={busy ||
                  (confirm === "accept" && (quote.qtyOptions.length > 0 && !quantity || !acceptedOn))} onClick={async () => {
                  const delivery = confirm === "send" ? [channel, notes.trim()].filter(Boolean).join(" · ") : notes.trim();
                  const recorded = await onRecord(confirm, confirm === "send" && channel === "Email" ? address : undefined, delivery || undefined,
                    confirm === "accept" ? quantity || undefined : undefined,
                    confirm === "accept" && acceptedOn !== todayIsoDate() ? acceptedOn : undefined);
                  if (!recorded) return;
                  if (confirm === "accept") setReference(notes.trim());
                  setNotes("");
                  setConfirm(null);
                }}><Check size={14}/>{confirm === "send" ? "I sent this quote" : confirm === "accept" ? "Customer accepted" : "Expire this quote"}</button>
                <button className="btn-link" disabled={busy} onClick={() => {
                  setConfirm(null); setNotes(""); setQuantity(""); setAcceptedOn(todayIsoDate());
                }}>Cancel</button>
              </>
            ) : stage === "draft" ? (
              <button className="btn" data-testid={`quote-send-${quote.id}`} onClick={() => setConfirm("send")}>Record as sent</button>
            ) : (
              <>
                <button className="btn btn-primary" data-testid={`quote-accept-${quote.id}`} onClick={() => setConfirm("accept")}>Record acceptance</button>
                <button className="btn-link" onClick={() => setConfirm("expire")}>Expire quote</button>
              </>
            )}
          </div>
        )}
        {canWrite && !confirm && <MachineSummary lines={quote.qtyOptions.length && !accepted ?
          quote.qtyOptions.flatMap(o => o.batch ? [o.batch] : []) : quote.lines}/>}
        {machining && !confirm && <ShopCopy quote={quote.id} status={quote.status} review={decision.data?.issue.version} />}
        {study && !confirm && <div className="sq-study">
          <strong>{study.partId} · Rev {study.toRevision}</strong>
          {accepted && !orderQty && <small>Accepted · {accepted.qty} {study.unit} at {formatMoney(accepted.unitPrice)} each · {formatMoney(accepted.totalPrice)}</small>}
          <small>Build {study.quantity} {study.unit}{shipDate && " · Requested " + formatShortDate(shipDate, true)}</small>
          {held && study.evidence?.plate && <button type="button" className="btn btn-primary" onClick={() => {
            const line = quote.lines[0] ?? quote.qtyOptions[0]?.batch;
            const priced = quoteStudyWithCosts(study, line?.configuration_json);
            if (prepareReviewInBom(client, priced, held, true)) navigate("eng.materials");
          }}>Edit a copy of Rev {study.toRevision}</button>}
          {study.evidence?.plate && <PlateLink plate={study.evidence.plate}
            label={held ? "View Rev " + study.toRevision + " drawing" : undefined} job={{ qty: study.quantity,
              label: [quote.id, study.evidence.proposedPart, study.partId, "Rev " + study.toRevision].join(" · ") }}/>}
          <StudyReview study={study} quoteId={quote.id}/>
        </div>}
        {!correction && !confirm && stage !== "closed" && stage !== "converted" && !estimate && (demand.size > 0 || (study && !routing && plants.length > 1)) && (
          <section className="sq-supply">
            <strong>Check availability</strong>
            {plants.length > 1 && !routing && <label className="sq-field">Ship from
              <select className="select" value={plant} onChange={(e) => setSelectedPlant(e.target.value)}>
                <option value="" disabled>Choose a plant…</option>
                {plants.map((p) => <option key={p.id} value={p.id}>{p.id} · {p.name}</option>)}
              </select>
            </label>}
            {checkedDate && <span>Requested for {formatShortDate(checkedDate, true)}</span>}
            {[...demand].map(([part, qty]) => (
              <button key={part} type="button" className="btn" data-testid={`quote-stock-${part}`}
                disabled={!plant && plants.length > 1} onClick={() => onCheck(part, qty, plant, checkedDate || shipDate,
                  study ? undefined : (from, date) => {
                    if (routing && from !== routing) return;
                    setSelectedPlant(from);
                    setCheckedDate(date);
                  })}>
                <span>{Number(qty.toFixed(6))} × {part}</span><ArrowRight size={13} />
              </button>
            ))}
          </section>
        )}
        {mayInvoice && !confirm && <button type="button" className={estimate || stage === "accepted" ? "btn btn-primary" : "btn"}
          data-testid={`quote-invoice-${quote.id}`} onClick={() => setInvoicing(invoiceForQuote(bill, seller))}>
          Make invoice <ArrowRight size={14}/>
        </button>}
        {!orderQty && createOrder}
        {quote.convertedSoId && <button type="button" className="btn btn-primary" onClick={() => onOpenOrder(quote.convertedSoId!)}>
          Open {quote.convertedSoId} <ArrowRight size={14}/>
        </button>}
        {quote.invoiceId && <button type="button" className="btn btn-primary" onClick={() => onOpenInvoice(quote.invoiceId!)}>
          Open {quote.invoiceId} <ArrowRight size={14}/>
        </button>}
      </aside>
    </div>
  );
}
