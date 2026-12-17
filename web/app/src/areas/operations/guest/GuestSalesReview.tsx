import { useEffect, useState, type ReactNode, type Ref } from "react";
import { ArrowRight } from "lucide-react";
import { salesCopyBody, salesCopyHeading, type SalesCustomerCopy } from "../SalesCustomerCopy";
import { CustomerPdfActions } from "./CustomerPdfActions";
import { ShareWork } from "../../../kept/ShareWork";
import { latestRevision, sameFields } from "../../../kept/work";
import { guestCustomerCopy, paperPdf, salesPaper } from "./guestSalesCopy";
import { formatSalesAmount, guestSaleTotals, recordView, salesKind, type GuestSalesRecord, type GuestSalesRevision } from "./guestSalesRecord";

interface Paper {
  revision: GuestSalesRevision;
  copy: SalesCustomerCopy;
  file?: File;
  failed?: boolean;
}

/** The revision's customer copy with the link its code carries, then its PDF. */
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
        setPaper({ revision, copy });
        const pdf = await paperPdf(made);
        if (live) setPaper({ revision, copy, file: new File([pdf], made.filename, { type: "application/pdf" }) });
      } catch {
        if (live) setPaper({ revision, copy, failed: true });
      }
    })();
    return () => { live = false; };
  }, [record, revision]);
  return paper?.revision === revision ? paper : { revision, copy: guestCustomerCopy(record, revision) };
}

export function GuestSalesReview({ record, revision, actionsRef, aside, onRevise, onConvert, invoice, onSelectRevision }: {
  record: GuestSalesRecord;
  revision: GuestSalesRevision;
  actionsRef: Ref<HTMLDivElement>;
  aside: ReactNode;
  onRevise: () => void;
  onConvert?: () => void;
  invoice?: GuestSalesRecord;
  onSelectRevision: (revision: number) => void;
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
          <ShareWork link={copy.link} title={copy.job || salesCopyHeading(copy)} subtitle={salesCopyHeading(copy)}
            noun={salesKind(record.kind).noun} codeOpen={codeOpen} onCodeOpen={setCodeOpen} />
        </div>
        {currentRevision && aside}
      </aside>
    </div>
  </>;
}
