import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Check, Copy, Download, Eye, MessageSquare, MessageSquareReply, Paperclip, Share2 } from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import { triggerBlobDownload } from "../../../lib/format";
import type { UnifiedQuoteRow } from "../SalesQuoteModel";
import { buyerDocument, buyerMessage } from "./document";
import "./buyer.css";

function MessageOffer({text, customer, onMessage}: {text:string; customer:string; onMessage?: () => void}) {
  const [open, setOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const [status, setStatus] = useState("");
  const message = useRef<HTMLDivElement>(null);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text);
      onMessage?.();
      setCopied(true);
      setStatus("Paste it into your conversation with " + customer + ".");
    } catch {
      if (message.current) window.getSelection()?.selectAllChildren(message.current);
      setStatus("Copy the selected message into your conversation.");
    }
  };
  const share = async () => {
    try { await navigator.share({text}); onMessage?.(); }
    catch (err) {
      if ((err as Error).name !== "AbortError") setStatus("This device couldn’t share the quote. Copy the message instead.");
    }
  };
  return <>
    <button className="btn" type="button" onClick={() => {setOpen(true); setCopied(false); setStatus("");}}>
      <MessageSquare size={14}/> Quote by message
    </button>
    {open && createPortal(<DrawerModal open title="Quote by message" subtitle={customer} onClose={() => setOpen(false)}
      footer={<div className="buyer-footer">
        {typeof navigator.share === "function" && <button className="btn" type="button" onClick={share}><Share2 size={14}/> Share…</button>}
        <button className="btn btn-primary" type="button" onClick={copy}>
          {copied ? <><Check size={14}/> Copied</> : <><Copy size={14}/> Copy message</>}
        </button>
      </div>}>
      <div className="buyer-review">
        <div className="buyer-message" ref={message}>{text}</div>
        <small role="status">{status || "Paste the customer’s answer into Open buyer reply to review it here."}</small>
      </div>
    </DrawerModal>, document.body)}
  </>;
}

export function BuyerCopy({ quote, seller, sample, onReply, onMessage }: {
  quote: UnifiedQuoteRow; seller: string; sample: boolean; onReply?: (text: string) => void; onMessage?: () => void;
}) {
  const [preview, setPreview] = useState(false);
  const buyer = useRef<HTMLIFrameElement>(null);
  const file = useMemo(() => buyerDocument(quote, seller, sample), [quote, seller, sample]);
  const practice = sample && quote.status === "sent";
  const open = () => triggerBlobDownload(file.blob, file.filename);
  useEffect(() => {
    if (!preview || !practice || !onReply) return;
    const receive = (event: MessageEvent) => {
      if (!buyer.current || event.source !== buyer.current.contentWindow ||
        event.data?.type !== "sample-buyer-reply" || typeof event.data.text !== "string") return;
      setPreview(false);
      onReply(event.data.text);
    };
    window.addEventListener("message",receive);
    return () => window.removeEventListener("message", receive);
  }, [preview, practice, onReply]);
  return <>
    <MessageOffer text={buyerMessage(quote, seller, sample)} customer={quote.customerName} onMessage={onMessage}/>
    <div className="buyer-actions">
      <button type="button" className="btn" onClick={() => setPreview(true)}>
        <Eye size={14}/>{practice ? "Try the buyer’s reply" : "Preview buyer copy"}
      </button>
      <button type="button" className="btn" onClick={open} aria-label="Download buyer copy" title="Download buyer copy">
        <Download size={15}/>
      </button>
    </div>
    <small>{practice ? "Choose as the customer, then review the reply here." :
      "Customers can reply offline. Attach this file to your message."}</small>
    {preview && createPortal(<DrawerModal open onClose={() => setPreview(false)} title="Buyer copy" width="lg" subtitle={file.filename}
      footer={<button type="button" className="btn btn-primary" onClick={open}><Download size={14}/> Download buyer copy</button>}>
      <iframe ref={buyer} title="Buyer copy" className="buyer-preview" sandbox="allow-scripts allow-downloads allow-forms"
        srcDoc={practice ? buyerDocument(quote, seller, sample, true).html : file.html}/>
    </DrawerModal>, document.body)}
  </>;
}

export type ReplyInput = { content?: File | string; quoteId?: string };

export function ImportReply({ onOpen, quoteId }: { onOpen: (reply: ReplyInput) => void; quoteId?: string }) {
  const [over, setOver] = useState(false);
  return <button type="button" className={"btn buyer-import" + (over ? " dragging" : "")}
    onDragOver={event => { event.preventDefault(); setOver(true); }} onDragLeave={() => setOver(false)}
    onDrop={event => {
      event.preventDefault();
      setOver(false);
      onOpen({quoteId, content:event.dataTransfer.files[0] || event.dataTransfer.getData("text/plain")});
    }}
    onClick={() => onOpen({quoteId})}>
    {over ? <Paperclip size={15}/> : <MessageSquareReply size={15}/>}
    {over ? "Drop reply" : "Open buyer reply"}
  </button>;
}
