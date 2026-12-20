import { useEffect, useState } from "react";
import { Check, Link2, QrCode, Share2 } from "lucide-react";
import { DrawerModal } from "../components/DrawerModal";
import { codeWords } from "./paper";
import { qrCode, qrSvg } from "./qr";
import "./kept.css";

const sharesBySheet = () => typeof navigator.share === "function" && window.matchMedia?.("(pointer: coarse)").matches;

/**
 * The link for someone else and its code: the share sheet on a phone, the link copied on a
 * computer, and the code shown large for someone in the room. Work nobody in the room could open
 * on a phone, such as a fit check whose model stays on a computer, shares its link alone.
 */
export function ShareWork({ link, title, subtitle, noun, code: offersCode = true, labels, previewLabel, onPreview, codeOpen, onCodeOpen }: {
  link?: string;
  /** What the person calls this work, such as the job. */
  title: string;
  subtitle?: string;
  noun: string;
  code?: boolean;
  labels?: { share: string; copy: string; copied: string };
  previewLabel?: string;
  onPreview?: (link: string) => void;
  codeOpen: boolean;
  onCodeOpen: (open: boolean) => void;
}) {
  const [copied, setCopied] = useState(false);
  const [manual, setManual] = useState(false);
  const sheet = sharesBySheet();
  const code = link && offersCode ? qrCode(link) : undefined;
  const text = labels ?? { share: "Share link", copy: "Copy link", copied: "Link copied" };
  useEffect(() => {
    setCopied(false);
    setManual(false);
  }, [link]);

  const copyLink = async () => {
    if (!link) return false;
    try {
      await navigator.clipboard.writeText(link);
      setCopied(true);
      setManual(false);
      return true;
    } catch {
      setManual(true);
      onCodeOpen(true);
      return false;
    }
  };

  const share = async () => {
    if (!link) return;
    await copyLink();
    if (sheet && code) onCodeOpen(true);
  };

  const action = <button type="button" className="btn" disabled={!link} onClick={() => void share()}>
    {copied ? <><Check size={15} /> {text.copied}</>
      : sheet ? <><Share2 size={15} /> {text.share}</>
        : <><Link2 size={15} /> {text.copy}</>}
  </button>;

  const modalFooter = <>
    {onPreview && link && (
      <button type="button" className="btn" onClick={() => { onCodeOpen(false); onPreview(link); }}>
        {previewLabel ?? "Preview customer view"}
      </button>
    )}
    <button type="button" className="btn btn-primary" disabled={!link} onClick={() => void copyLink()}>
      {copied ? <><Check size={15} /> {text.copied}</> : <><Link2 size={15} /> {text.copy}</>}
    </button>
  </>;

  return <>
    {action}
    {code && <button type="button" className="btn" aria-label="QR code" onClick={() => onCodeOpen(true)}>
      <QrCode size={15} /><span className="kept-wide"> QR code</span>
    </button>}
    {codeOpen && link && (code || manual) && <DrawerModal open variant="modal" width="sm" title={title} subtitle={subtitle}
      onClose={() => onCodeOpen(false)} footer={modalFooter}>
      <figure className="kept-code">
        {code && <>
          <div dangerouslySetInnerHTML={{ __html: qrSvg(code) }} />
          <figcaption>{codeWords(noun, link).title}<br /><small>{codeWords(noun, link).address}</small></figcaption>
        </>}
        <label className="sq-field kept-code-link">
          {manual ? "Select and copy the link" : `Link to this ${noun}`}
          <input className="input" readOnly autoFocus={manual} value={link} onFocus={event => event.currentTarget.select()} />
        </label>
        {copied && <p className="kept-status" role="status">{text.copied}</p>}
      </figure>
    </DrawerModal>}
  </>;
}
