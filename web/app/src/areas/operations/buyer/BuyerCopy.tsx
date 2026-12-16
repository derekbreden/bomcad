import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Download, Eye, MessageSquareReply, Paperclip } from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import { triggerBlobDownload } from "../../../lib/format";
import type { UnifiedQuoteRow } from "../SalesQuoteModel";
import { buyerDocument } from "./document";
import "./buyer.css";

export function BuyerCopy({ quote, seller, sample, onReply }: {
  quote: UnifiedQuoteRow; seller: string; sample: boolean; onReply?: (text: string) => void;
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
