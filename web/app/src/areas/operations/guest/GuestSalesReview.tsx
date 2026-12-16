import { useEffect, useMemo, useState, type ReactNode, type Ref } from "react";
import { ArrowRight, Download, Printer } from "lucide-react";
import { salesCopyBody, salesCopyHtml, salesCopyStem, type SalesCustomerCopy } from "../SalesCustomerCopy";
import { printDocument } from "../../../lib/printDocument";
import { openSalesWorkspace, requestSalesHosting, type SalesInvitation } from "../../../lib/salesWorkspaceTransfer";
import { guestCustomerCopy, serviceSalePdf } from "./guestSalesCopy";
import { guestSalesFile, salesFieldsEqual, type GuestSalesRecord, type GuestSalesRevision } from "./guestSalesRecord";

function useDownloadPdf(copy: SalesCustomerCopy) {
  const [download, setDownload] = useState<{ copy: SalesCustomerCopy; url: string; filename?: string; failed?: boolean }>();
  useEffect(() => {
    let current = true;
    let url = "";
    void serviceSalePdf(copy).then(({ blob, filename }) => {
      if (current) {
        url = URL.createObjectURL(blob);
        setDownload({ copy, url, filename });
      }
    }).catch(() => {
      if (current) setDownload({ copy, url: "", failed: true });
    });
    return () => {
      current = false;
      if (url) URL.revokeObjectURL(url);
    };
  }, [copy]);
  return download?.copy === copy ? download : undefined;
}

export function GuestSalesReview({ record, revision, invitation, actionsRef, onDownload, afterDownload, onRevise, onConvert, onSelectRevision }: {
  record: GuestSalesRecord;
  revision: GuestSalesRevision;
  invitation?: SalesInvitation;
  actionsRef: Ref<HTMLDivElement>;
  onDownload: () => void;
  afterDownload: ReactNode;
  onRevise: () => void;
  onConvert?: () => void;
  onSelectRevision: (revision: number) => void;
}) {
  const copy = useMemo(() => guestCustomerCopy(record, revision), [record, revision]);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [workspaceAddress, setWorkspaceAddress] = useState("");
  const pdf = useDownloadPdf(copy);
  const stem = salesCopyStem(copy.customer, copy.job, copy.number, revision.revision);
  const currentRevision = revision.revision === record.revisions.length;
  const editing = !salesFieldsEqual(record.draft, record.revisions[record.revisions.length - 1].fields);
  const continueInWorkspace = (address: string) => {
    setError("");
    setNotice("");
    try {
      openSalesWorkspace(address, guestSalesFile(record));
      setNotice("Sign in to the workspace to review the import.");
    } catch (err) {
      setError(err instanceof Error ? err.message : "Open your workspace and import the editable copy.");
    }
  };
  return <>
    <div className="gs-output-actions" ref={actionsRef} role="group" aria-label="Customer copy actions" tabIndex={-1}>
      {pdf?.url
        ? <a className="btn btn-primary" href={pdf.url} download={pdf.filename}><Download size={15} /> Download PDF</a>
        : !pdf?.failed && <button type="button" className="btn btn-primary" disabled>Preparing PDF…</button>}
      <button type="button" className="btn" onClick={() => {
        setError(printDocument(salesCopyHtml(copy), stem) ? "" : "Open the PDF to print your customer copy.");
      }}><Printer size={15} /> {pdf?.failed ? "Print or save PDF" : "Print"}</button>
      {record.revisions.length > 1 && <label className="gs-revision-select">
        Revision <select className="select" value={revision.revision} onChange={e => onSelectRevision(Number(e.target.value))}>
          {[...record.revisions].reverse().map(version => <option key={version.revision} value={version.revision}>
            {version.revision}{version.revision === record.revisions.length ? " · Latest" : ""}
          </option>)}
        </select>
      </label>}
    </div>
    <div className="sq-review">
      <article className="sq-paper customer-copy" aria-label={`Customer ${record.kind}`}
        dangerouslySetInnerHTML={{ __html: salesCopyBody(copy) }} />
      <aside className="sq-summary gs-review-actions">
        <button type="button" className="btn" onClick={onRevise}>
          {editing ? "Back to draft" : currentRevision ? `Revise ${record.kind}` : "Edit latest draft"}
        </button>
        {currentRevision && <>
          {onConvert && <button type="button" className="btn" onClick={onConvert}>Make invoice <ArrowRight size={14} /></button>}
          <button type="button" className="btn" onClick={onDownload}>
            <Download size={14} /> Download editable copy
          </button>
          {afterDownload}
          {!editing && (invitation ? <button type="button" className="btn btn-primary"
            onClick={() => continueInWorkspace(invitation.address)}>Continue in {invitation.host} <ArrowRight size={14}/></button>
          : <details className="sq-inquiry gs-workspace">
            <summary>Save to a workspace</summary>
            <form className="sq-fields" onSubmit={event => {
              event.preventDefault();
              continueInWorkspace(workspaceAddress);
            }}>
              <label className="sq-field">Workspace address
                <input type="text" className="input" inputMode="url" required value={workspaceAddress}
                  placeholder="shop.example.com" onChange={e => setWorkspaceAddress(e.target.value)} />
              </label>
              <button type="submit" className="btn">Open workspace <ArrowRight size={14} /></button>
              <a className="btn-link" href={requestSalesHosting(record.id)}>Ask Derek for a hosted workspace</a>
            </form>
          </details>)}
        </>}
        {notice && <small role="status">{notice}</small>}
        {error && <p role="alert">{error}</p>}
      </aside>
    </div>
  </>;
}
