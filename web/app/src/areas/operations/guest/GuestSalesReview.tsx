import { useEffect, useState, type ReactNode, type Ref } from "react";
import { ArrowRight, Download, Printer } from "lucide-react";
import { salesCopyBody, salesCopyHeading, salesCopyHtml, type SalesCustomerCopy } from "../SalesCustomerCopy";
import { printDocument } from "../../../lib/printDocument";
import { saveFile } from "../../../kept/save";
import { ShareWork } from "../../../kept/ShareWork";
import { latestRevision, sameFields } from "../../../kept/work";
import { guestCustomerCopy, paperPdf, salesPaper } from "./guestSalesCopy";
import { salesKind, type GuestSalesRecord, type GuestSalesRevision } from "./guestSalesRecord";

interface Paper {
  revision: GuestSalesRevision;
  copy: SalesCustomerCopy;
  filename?: string;
  pdf?: Blob;
  failed?: boolean;
}

/** The revision's customer copy with the link its code carries, then its PDF. */
function usePaper(record: GuestSalesRecord, revision: GuestSalesRevision) {
  const [paper, setPaper] = useState<Paper>();
  useEffect(() => {
    let live = true;
    void (async () => {
      const made = await salesPaper(record, revision);
      if (!live) return;
      setPaper({ revision, copy: made.copy, filename: made.filename });
      try {
        const pdf = await paperPdf(made);
        if (live) setPaper({ revision, copy: made.copy, filename: made.filename, pdf });
      } catch {
        if (live) setPaper({ revision, copy: made.copy, filename: made.filename, failed: true });
      }
    })();
    return () => { live = false; };
  }, [record, revision]);
  return paper?.revision === revision ? paper : { revision, copy: guestCustomerCopy(record, revision) };
}

export function GuestSalesReview({ record, revision, actionsRef, aside, onRevise, onConvert, onSelectRevision }: {
  record: GuestSalesRecord;
  revision: GuestSalesRevision;
  actionsRef: Ref<HTMLDivElement>;
  aside: ReactNode;
  onRevise: () => void;
  onConvert?: () => void;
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
      {paper.pdf && paper.filename
        ? <button type="button" className="btn btn-primary" onClick={() => void saveFile(paper.pdf!, paper.filename!)}>
          <Download size={15} /> Download PDF
        </button>
        : !paper.failed && <button type="button" className="btn btn-primary" disabled>Preparing PDF…</button>}
      <button type="button" className="btn" onClick={() => {
        setError(printDocument(salesCopyHtml(copy), paper.filename?.replace(/\.pdf$/, "")) ? "" : "Open the PDF to print your customer copy.");
      }}><Printer size={15} /> {paper.failed ? "Print or save PDF" : "Print"}</button>
      <ShareWork link={copy.link} title={copy.job || salesCopyHeading(copy)} subtitle={salesCopyHeading(copy)}
        noun={salesKind(record.kind).noun} codeOpen={codeOpen} onCodeOpen={setCodeOpen} />
      <button type="button" className="btn" onClick={onRevise}>
        {editing ? "Back to draft" : currentRevision ? `Revise ${record.kind}` : "Edit latest draft"}
      </button>
      {record.revisions.length > 1 && <label className="gs-revision-select">
        Revision <select className="select" value={revision.revision} onChange={e => onSelectRevision(Number(e.target.value))}>
          {[...record.revisions].reverse().map(version => <option key={version.revision} value={version.revision}>
            {version.revision}{version.revision === latest?.revision ? " · Latest" : ""}
          </option>)}
        </select>
      </label>}
    </div>
    <div className="sq-review">
      <article className="sq-paper customer-copy" aria-label={`Customer ${record.kind}`}
        onClick={event => {
          if (!(event.target instanceof Element) || !event.target.closest(".work-code")) return;
          event.preventDefault();
          setCodeOpen(true);
        }}
        dangerouslySetInnerHTML={{ __html: salesCopyBody(copy) }} />
      <aside className="sq-summary gs-review-actions">
        {currentRevision && <>
          {onConvert && <button type="button" className="btn" onClick={onConvert}>Make invoice <ArrowRight size={14} /></button>}
          {aside}
        </>}
        {error && <p role="alert">{error}</p>}
      </aside>
    </div>
  </>;
}
