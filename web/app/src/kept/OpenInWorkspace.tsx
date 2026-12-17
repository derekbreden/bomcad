import { useState } from "react";
import { ArrowRight } from "lucide-react";
import type { KeptWork, WorkKind } from "./work";
import { hostingRequest, openInWorkspace, type Invitation } from "./workspace";
import "./kept.css";

/**
 * The one way a tool carries its work into a workspace: the person names their workspace, or
 * continues in the one an invitation named, and the work opens there in a new tab.
 */
export function OpenInWorkspace<Fields>({ kind, work, files, invitation }: {
  kind: WorkKind<Fields>;
  work: KeptWork<Fields>;
  /** Files the work refers to and doesn't carry, such as a model. */
  files?: () => Promise<File[]>;
  invitation?: Invitation;
}) {
  const [address, setAddress] = useState(invitation?.address ?? "");
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const invited = invitation?.recordId === work.id ? invitation : undefined;

  function open(address: string) {
    setError("");
    setNotice("");
    try {
      openInWorkspace(address, kind, work, files);
      setNotice("Continue in the workspace tab.");
    } catch (err) {
      setError(err instanceof Error ? err.message : "Open your workspace and choose the file there.");
    }
  }

  return <div className="kept-workspace">
    {invited ? <button type="button" className="btn btn-primary" onClick={() => open(invited.address)}>
      Continue in {invited.host} <ArrowRight size={14} />
    </button> : <details>
      <summary>Open in your workspace</summary>
      <div className="kept-workspace-fields">
        <label>Workspace address
          <input type="text" className="input" inputMode="url" value={address} placeholder="shop.example.com"
            onChange={event => setAddress(event.target.value)}
            onKeyDown={event => {
              if (event.key !== "Enter") return;
              event.preventDefault();
              open(address);
            }} />
        </label>
        <button type="button" className="btn" onClick={() => open(address)}>Open workspace <ArrowRight size={14} /></button>
        <a className="btn-link" href={hostingRequest(kind, work)}>Ask Derek for a hosted workspace</a>
      </div>
    </details>}
    {notice && <small role="status">{notice}</small>}
    {error && <p role="alert">{error}</p>}
  </div>;
}
