import { useRef, useState } from "react";
import { Mail, X } from "lucide-react";
import { isTauriRuntime, tauriInvoke } from "../api/client";
import { studioFor } from "../lib/studios";
import { DESTINATIONS, type DestinationId } from "../types/domain";
import { version } from "../../package.json";

export const supportAddress = "derekbreden+bomcad@gmail.com";

export function supportDraft(message: string, screen?: string) {
  const subject = screen ? `Bomcad · ${screen} · ${version}` : "Bomcad";
  const body = message.trim();
  const href = `mailto:${supportAddress}?subject=${encodeURIComponent(subject)}&body=${encodeURIComponent(body)}`;
  return { subject, body, href };
}

export function WriteToDerek({ destination }: { destination?: DestinationId }) {
  const page = DESTINATIONS.find((item) => item.id === destination)?.label ?? "Welcome";
  const studio = destination && studioFor(destination)?.title;
  const screen = studio && studio !== page ? `${studio} / ${page}` : page;
  const dialog = useRef<HTMLDialogElement>(null);
  const [text, setText] = useState("");
  const [include, setInclude] = useState(false);
  const [notice, setNotice] = useState("");
  const draft = supportDraft(text, include ? screen : undefined);

  const compose = async () => {
    try {
      if (isTauriRuntime()) {
        await tauriInvoke("compose_support_email", { url: draft.href });
      } else {
        window.location.href = draft.href;
      }
      setNotice("Send it from your mail app. If it didn’t open, copy the message below.");
    } catch {
      setNotice("Copy your message and email it to the address above.");
    }
  };
  return (
    <>
      <button type="button" className="icon-btn" title="Write to Derek" aria-label="Write to Derek"
        onClick={() => dialog.current?.showModal()}>
        <Mail size={16} />
      </button>
      <dialog ref={dialog} className="modal-card support-note" aria-labelledby="support-title"
        onClose={() => { setNotice(""); setInclude(false); setText(""); }}
        onKeyDown={(event) => event.stopPropagation()}>
        <div className="modal-header">
          <strong id="support-title">Write to Derek</strong>
          <button className="btn btn-icon btn-ghost" type="button" aria-label="Close" onClick={() => dialog.current?.close()}>
            <X size={16} />
          </button>
        </div>
        <div className="modal-body">
          <div className="field">
            <label htmlFor="support-message">What were you trying to do?</label>
            <textarea id="support-message" className="input" rows={5} maxLength={1000} value={text}
              onChange={(event) => { setText(event.target.value); setNotice(""); }} />
          </div>
          <label className="support-context">
            <input type="checkbox" checked={include} onChange={(event) => setInclude(event.target.checked)} />
            Include {screen} and version {version}
          </label>
          <p>Leave out customer names, account numbers and company files. You’ll review the email to {supportAddress} before sending.</p>
          <span role="status">{notice}</span>
        </div>
        <div className="modal-footer">
          <button type="button" className="btn" disabled={!draft.body} onClick={async () => {
            try {
              await navigator.clipboard.writeText(`${draft.subject}\n\n${draft.body}`);
              setNotice("Copied. Paste it into your email.");
            } catch {
              dialog.current?.querySelector("textarea")?.select();
              setNotice("Use Copy to take the selected text.");
            }
          }}>Copy message</button>
          <button type="button" className="btn btn-primary" disabled={!draft.body} onClick={compose}>Open email</button>
        </div>
      </dialog>
    </>
  );
}
