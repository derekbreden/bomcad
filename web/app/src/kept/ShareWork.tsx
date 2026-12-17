import { useEffect, useState } from "react";
import { Check, Link2, QrCode, Share2 } from "lucide-react";
import { DrawerModal } from "../components/DrawerModal";
import { codeWords } from "./paper";
import { qrCode, qrSvg } from "./qr";
import "./kept.css";

const sharesBySheet = () => typeof navigator.share === "function" && window.matchMedia?.("(pointer: coarse)").matches;

/**
 * The link for someone else and its code: the share sheet on a phone, the link copied on a
 * computer, and the code shown large for someone in the room.
 */
export function ShareWork({ link, title, subtitle, noun, codeOpen, onCodeOpen }: {
  link?: string;
  /** What the person calls this work, such as the job. */
  title: string;
  subtitle?: string;
  noun: string;
  codeOpen: boolean;
  onCodeOpen: (open: boolean) => void;
}) {
  const [copied, setCopied] = useState(false);
  const [manual, setManual] = useState(false);
  const sheet = sharesBySheet();
  const code = link ? qrCode(link) : undefined;
  useEffect(() => {
    setCopied(false);
    setManual(false);
  }, [link]);

  const share = async () => {
    if (!link) return;
    if (sheet) {
      try {
        await navigator.share({ title, url: link });
      } catch (error) {
        if (!(error instanceof DOMException && error.name === "AbortError")) onCodeOpen(true);
      }
      return;
    }
    try {
      await navigator.clipboard.writeText(link);
      setCopied(true);
    } catch {
      setManual(true);
      onCodeOpen(true);
    }
  };
  const action = <button type="button" className="btn" disabled={!link} onClick={() => void share()}>
    {sheet ? <><Share2 size={15} /> Share</> : copied ? <><Check size={15} /> Link copied</> : <><Link2 size={15} /> Copy link</>}
  </button>;

  return <>
    {action}
    {code && <button type="button" className="btn" aria-label="QR code" onClick={() => onCodeOpen(true)}>
      <QrCode size={15} /><span className="kept-wide"> QR code</span>
    </button>}
    {codeOpen && code && link && <DrawerModal open variant="modal" width="sm" title={title} subtitle={subtitle}
      onClose={() => onCodeOpen(false)} footer={action}>
      <figure className="kept-code">
        <div dangerouslySetInnerHTML={{ __html: qrSvg(code) }} />
        <figcaption>{codeWords(noun, link).title}<br /><small>{codeWords(noun, link).address}</small></figcaption>
        {manual && <label className="sq-field">Select and copy the link
          <input className="input" readOnly autoFocus value={link} onFocus={event => event.currentTarget.select()} />
        </label>}
      </figure>
    </DrawerModal>}
  </>;
}
