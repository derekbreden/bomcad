import { useState } from "react";
import { ArrowRight } from "lucide-react";
import { openSalesWorkspace, requestSalesHosting, type SalesInvitation } from "../../../lib/salesWorkspaceTransfer";
import { workFile } from "../../../kept/work";
import type { GuestSalesRecord } from "./guestSalesRecord";

/** Carries the estimate or invoice as it stands, draft included, into a workspace the person signs in to. */
export function GuestSalesWorkspace({ record, invitation }: { record: GuestSalesRecord; invitation?: SalesInvitation }) {
  const [address, setAddress] = useState("");
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");

  function continueInWorkspace(address: string) {
    setError("");
    setNotice("");
    try {
      openSalesWorkspace(address, workFile(record));
      setNotice("Continue in the workspace tab.");
    } catch (err) {
      setError(err instanceof Error ? err.message : "Open your workspace and choose this PDF there.");
    }
  }

  return <>
    {invitation ? <button type="button" className="btn btn-primary"
      onClick={() => continueInWorkspace(invitation.address)}>Continue in {invitation.host} <ArrowRight size={14}/></button>
    : <details className="sq-inquiry gs-workspace">
      <summary>Save to a workspace</summary>
      <div className="sq-fields">
        <label className="sq-field">Workspace address
          <input type="text" className="input" inputMode="url" value={address}
            placeholder="shop.example.com" onChange={event => setAddress(event.target.value)}
            onKeyDown={event => {
              if (event.key !== "Enter") return;
              event.preventDefault();
              continueInWorkspace(address);
            }} />
        </label>
        <button type="button" className="btn" onClick={() => continueInWorkspace(address)}>Open workspace <ArrowRight size={14} /></button>
        <a className="btn-link" href={requestSalesHosting(record.id)}>Ask Derek for a hosted workspace</a>
      </div>
    </details>}
    {notice && <small role="status">{notice}</small>}
    {error && <p role="alert">{error}</p>}
  </>;
}
