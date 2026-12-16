import { useEffect, useRef, useState } from "react";
import { ArrowRight, Check, LockKeyhole, Upload } from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import { formatMoney, formatShortDate } from "../../../lib/format";
import type { UnifiedQuoteRow } from "../SalesQuoteModel";
import { requestedShipDate } from "../SalesStudy";
import { changeAllowed, maxReplyBytes, offerTerms, readReply, replyLines, type BuyerReply } from "./offer";
import type { ReplyInput } from "./BuyerCopy";

export function OfferRequest({reply}: {reply: BuyerReply}) {
  const {quote, choice, name, qty:quantity, decision, price, ship, message, po} = reply;
  const option = offerTerms(quote).choices.find(c => c.choice === choice)!;
  const {unit, amount} = option;
  const lines = replyLines(quote, choice);
  const single = lines.length === 1 ? lines[0] : undefined;
  const when = requestedShipDate(quote);
  const cash = (n: string | number) => formatMoney(n, quote.currency);
  const qty = choice ?? single?.qty;
  const rate = single?.unit_price || quote.qtyOptions.find(c => c.qty === choice)?.unitPrice;
  const changes = decision === "change";
  const row = (label:string, before:string, proposed?:string) => <tr><th scope="row">{label}</th>
    <td>{before}</td>{changes && <td>{proposed || "—"}</td>}</tr>;
  return <section className="buyer-request">
    <span><LockKeyhole size={13}/>{changes ? "Change request" : "Acceptance"} · {quote.id}</span>
    <h3>{name} · {quote.customerName}</h3>
    <p>{quote.title}</p>
    <table aria-label="Customer terms">
      <thead><tr><th></th><th>Quoted</th>{changes && <th>Requested</th>}</tr></thead>
      <tbody>
        {qty && row("Quantity", qty + " " + unit, quantity && quantity + " " + unit)}
        {rate && row("Unit price", cash(rate), price && cash(price))}
        {row("Before tax", cash(amount), (quantity || price) && rate && qty ?
          cash(Number(quantity || qty) * Number(price || rate)) : undefined)}
        {(when || ship) && row("Ship date", when ? formatShortDate(when,true) : "—", ship && formatShortDate(ship,true))}
      </tbody>
    </table>
    {po && <p>PO · <strong>{po}</strong></p>}
    {message && <blockquote>{message}</blockquote>}
    {changes && <small>Saving a new draft closes the previous offer. The buyer must accept the new terms.</small>}
  </section>;
}

interface ReviewProps {
  input: ReplyInput;
  quotes: UnifiedQuoteRow[];
  onClose: () => void;
  onAccept: (reply: BuyerReply) => Promise<boolean>;
  onChange: (reply: BuyerReply) => void;
  refresh?: () => Promise<unknown>;
}

export function ReviewReply({input, quotes, onClose, onAccept, onChange, refresh}: ReviewProps) {
  const [text, setText] = useState("");
  const [error, setError] = useState("");
  const [confirmed, setConfirmed] = useState("");
  const [busy, setBusy] = useState(false);
  const [loading, setLoading] = useState(!!refresh);
  const [unavailable, setUnavailable] = useState(false);
  const picker = useRef<HTMLInputElement>(null);
  const generation = useRef(0);
  const load = async (content?: File | string) => {
    const version = ++generation.current;
    setError("");
    setConfirmed("");
    setText("");
    if (!content) return;
    if (typeof content === "string") return setText(content);
    if (content.size > maxReplyBytes || !/\.txt$/i.test(content.name)) {
      return setError("Choose the buyer’s .txt reply file, or paste their reply.");
    }
    try {
      const value = await content.text();
      if (version === generation.current) setText(value);
    } catch {
      if (version === generation.current) setError("Couldn’t read this file. Paste the reply instead.");
    }
  };
  const [initialRefresh] = useState(() => refresh);
  useEffect(() => {
    void load(input.content);
    if (initialRefresh) void initialRefresh().catch(() => setUnavailable(true)).finally(() => setLoading(false));
  }, [input, initialRefresh]);

  let issue = error;
  let reply: BuyerReply | undefined;
  if (unavailable) issue = "Couldn’t check the latest offer. Reconnect and try again.";
  else if (text.trim() && !loading) try {
    const result = readReply(text, quotes);
    if (input.quoteId && result.quote.id !== input.quoteId) issue = "This reply is for " + result.quote.id + ". Open that quote instead.";
    else reply = result;
  } catch (e) { issue = (e as Error).message; }
  const change = reply?.decision === "change";
  const canRevise = !!reply && (!change || changeAllowed(reply.quote));
  const next = async () => {
    if (!reply || busy || !canRevise || confirmed !== text) return;
    if (change) return onChange(reply);
    setBusy(true);
    try {
      if (!await onAccept(reply)) setError("This reply could not be recorded. Check that the offer is still current.");
    } finally { setBusy(false); }
  };
  return <DrawerModal open onClose={() => { if (!busy) onClose(); }} title="Buyer reply" width="md" testId="buyer-reply"
    subtitle={input.quoteId} footer={<div className="buyer-footer">
      <button type="button" className="btn" disabled={busy} onClick={onClose}>Close</button>
      {reply && canRevise && <button type="button" className="btn btn-primary" disabled={busy || !!issue || confirmed !== text}
        onClick={() => void next()}>{change ? <>Prepare revision <ArrowRight size={14}/></> : <><Check size={14}/> Record acceptance</>}</button>}
    </div>}>
    <div className="buyer-review" onDragOver={e => e.preventDefault()} onDrop={e => {
      e.preventDefault();
      if (!busy) void load(e.dataTransfer.files[0] || e.dataTransfer.getData("text/plain"));
    }}>
      <input hidden type="file" ref={picker} accept=".txt,text/plain" aria-label="Reply file" disabled={busy}
        onChange={e => { void load(e.target.files?.[0]); e.target.value = ""; }}/>
      {reply ? <>
        <OfferRequest reply={reply}/>
        <details><summary>Original reply</summary><pre>{text}</pre></details>
        <button className="btn-link" type="button" disabled={busy} onClick={() => void load()}>Use another reply</button>
        {canRevise ? <label className="buyer-confirm">
          <input type="checkbox" disabled={busy} checked={confirmed === text} onChange={e => setConfirmed(e.target.checked ? text : "")}/>
          <span>I confirmed this came from {reply.name}.</span>
        </label> : <p>Reopen the original configuration to price this request.</p>}
      </> : <>
        <button className="buyer-file" type="button" onClick={() => picker.current?.click()}>
          <Upload size={22}/>Choose or drop a reply file<small>Reply-… .txt</small>
        </button>
        <label className="sq-field">Or paste the reply
          <textarea className="input" rows={7} placeholder="Accept or Change line, or the full reply…" value={text}
            onChange={e => void load(e.target.value)}/>
        </label>
        {loading && <span role="status">Checking the latest offer…</span>}
      </>}
      {issue && <p role="alert">{issue}</p>}
    </div>
  </DrawerModal>;
}
