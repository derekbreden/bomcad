import { useEffect, useState, type ReactNode, type Ref } from "react";
import { ArrowRight, Check, KeyRound } from "lucide-react";
import { salesCopyBody, salesCopyHeading, type SalesCustomerCopy } from "../SalesCustomerCopy";
import { CustomerPdfActions } from "./CustomerPdfActions";
import { ShareWork } from "../../../kept/ShareWork";
import { latestRevision, sameFields } from "../../../kept/work";
import { guestCustomerCopy, paperPdf, salesPaper } from "./guestSalesCopy";
import { formatSalesAmount, guestSaleTotals, recordView, salesKind, type GuestSalesRecord, type GuestSalesRevision } from "./guestSalesRecord";

interface Paper {
  revision: GuestSalesRevision;
  copy: SalesCustomerCopy;
  customerLink?: string;
  recoveryLink?: string;
  file?: File;
  failed?: boolean;
}

/** The revision's customer copy with its customer and seller recovery links, then its PDF. */
function usePaper(record: GuestSalesRecord, revision: GuestSalesRevision) {
  const [paper, setPaper] = useState<Paper>();
  useEffect(() => {
    let live = true;
    void (async () => {
      let copy = guestCustomerCopy(record, revision);
      try {
        const made = await salesPaper(record, revision);
        if (!live) return;
        copy = made.copy;
        setPaper({ revision, copy, customerLink: made.customerLink, recoveryLink: made.recoveryLink });
        const pdf = await paperPdf(made);
        if (live) {
          setPaper({
            revision, copy, customerLink: made.customerLink, recoveryLink: made.recoveryLink,
            file: new File([pdf], made.filename, { type: "application/pdf" }),
          });
        }
      } catch {
        if (live) setPaper({ revision, copy, failed: true });
      }
    })();
    return () => { live = false; };
  }, [record, revision]);
  return paper?.revision === revision ? paper : { revision, copy: guestCustomerCopy(record, revision) };
}

function RecoveryLinkAction({ link }: { link?: string }) {
  const [copied, setCopied] = useState(false);
  const [manual, setManual] = useState(false);
  useEffect(() => {
    setCopied(false);
    setManual(false);
  }, [link]);
  if (!link) return null;
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(link);
      setCopied(true);
      setManual(false);
    } catch {
      setManual(true);
    }
  };
  return <div className="gs-recovery-link">
    <button type="button" className="btn btn-ghost" onClick={() => void copy()}>
      {copied ? <><Check size={14} /> Recovery link copied</> : <><KeyRound size={14} /> Copy recovery link</>}
    </button>
    {manual && <label className="sq-field">Your editable recovery link
      <input className="input" readOnly autoFocus value={link} onFocus={event => event.currentTarget.select()} />
    </label>}
  </div>;
}

export function GuestSalesReview({ record, revision, actionsRef, aside, onRevise, onConvert, invoice, onSelectRevision, onPreviewCustomer }: {
  record: GuestSalesRecord;
  revision: GuestSalesRevision;
  actionsRef: Ref<HTMLDivElement>;
  aside: ReactNode;
  onRevise: () => void;
  onConvert?: () => void;
  invoice?: GuestSalesRecord;
  onSelectRevision: (revision: number) => void;
  onPreviewCustomer?: (link: string) => void;
}) {
  const paper = usePaper(record, revision);
  const { copy } = paper;
  const [error, setError] = useState("");
  const [codeOpen, setCodeOpen] = useState(false);
  const latest = latestRevision(record);
  const currentRevision = revision.revision === latest?.revision;
  const editing = !latest || !sameFields(record.draft, latest.fields);
  return <>
    <div className="gs-output-actions" ref={actionsRef} role="group" aria-label="Customer copy actions" tabIndex={-1}>
      <CustomerPdfActions file={paper.file} failed={paper.failed} copies={[copy]} onIssue={setError} />
      <button type="button" className="btn" onClick={onRevise}>
        {editing ? "Back to draft" : currentRevision ? `Revise ${record.kind}` : "Edit latest draft"}
      </button>
      {onConvert && <button type="button" className="btn" onClick={onConvert}>
        {!invoice ? "Make invoice" : recordView(invoice) === "edit" ? "Open invoice draft"
          : `Open invoice · ${formatSalesAmount(guestSaleTotals(invoice.draft).total)}`} <ArrowRight size={14} />
      </button>}
      {record.revisions.length > 1 && <label className="gs-revision-select">
        Revision <select className="select" value={revision.revision} onChange={e => onSelectRevision(Number(e.target.value))}>
          {[...record.revisions].reverse().map(version => <option key={version.revision} value={version.revision}>
            {version.revision}{version.revision === latest?.revision ? " · Latest" : ""}
          </option>)}
        </select>
      </label>}
    </div>
    {error && <p className="gs-issue" role="alert">{error}</p>}
    <div className="sq-review">
      <article className="sq-paper customer-copy" aria-label={`Customer ${record.kind}`}
        onClick={event => {
          if (!(event.target instanceof Element) || !event.target.closest(".work-code")) return;
          event.preventDefault();
          setCodeOpen(true);
        }}
        dangerouslySetInnerHTML={{ __html: salesCopyBody(copy) }} />
      <aside className="sq-summary gs-review-actions">
        <div className="gs-link-actions">
          <ShareWork link={paper.customerLink} title={copy.job || salesCopyHeading(copy)} subtitle={salesCopyHeading(copy)}
            noun={salesKind(record.kind).noun}
            labels={{ share: "Share with customer", copy: "Copy customer link", copied: "Customer link copied" }}
            previewLabel="Preview customer view"
            onPreview={onPreviewCustomer}
            codeOpen={codeOpen} onCodeOpen={setCodeOpen} />
        </div>
        <RecoveryLinkAction link={paper.recoveryLink} />
        {currentRevision && aside}
      </aside>
    </div>
  </>;
}
