import { useEffect, useMemo, useState } from "react";
import { Download, Printer } from "lucide-react";
import { printDocument } from "../lib/printDocument";
import { workLink } from "./link";
import { OpenInWorkspace } from "./OpenInWorkspace";
import { saveFile } from "./save";
import { ShareWork } from "./ShareWork";
import { sheetBody, sheetHtml, sheetPdf, type Sheet } from "./sheet";
import { latestRevision, workAt, type KeptWork, type WorkKind, type WorkRevision } from "./work";
import "./sheet.css";

interface Paper {
  revision: number;
  link?: string;
  pdf?: Blob;
  failed?: boolean;
}

/**
 * One revision of a piece of work as its paper: on screen, printed, as the PDF that carries it,
 * as a link and its code, and on its way to a workspace.
 */
export function PaperView<Fields>({ kind, work, revision, sheetOf, filename, editLabel, onEdit, onSelectRevision }: {
  kind: WorkKind<Fields>;
  work: KeptWork<Fields>;
  revision: WorkRevision<Fields>;
  sheetOf: (work: KeptWork<Fields>, revision: WorkRevision<Fields>) => Sheet;
  /** The PDF's name without its extension. */
  filename: string;
  editLabel: string;
  onEdit: () => void;
  onSelectRevision: (revision: number) => void;
}) {
  const sheet = useMemo(() => sheetOf(work, revision), [sheetOf, work, revision]);
  const [paper, setPaper] = useState<Paper>();
  const [codeOpen, setCodeOpen] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    let live = true;
    const shown = workAt(work, revision.revision);
    void (async () => {
      const link = await workLink(kind, shown);
      if (!live) return;
      setPaper({ revision: revision.revision, link });
      try {
        const pdf = await sheetPdf(sheet, kind, shown, link);
        if (live) setPaper({ revision: revision.revision, link, pdf });
      } catch {
        if (live) setPaper({ revision: revision.revision, link, failed: true });
      }
    })();
    return () => { live = false; };
  }, [kind, work, revision, sheet]);
  const current = paper?.revision === revision.revision ? paper : undefined;
  const latest = latestRevision(work);
  return <div className="kept-review">
    <div className="kept-toolbar" role="group" aria-label={`${kind.noun[0].toUpperCase() + kind.noun.slice(1)} actions`}>
      {current?.pdf ? <button type="button" className="btn btn-primary" onClick={() => void saveFile(current.pdf!, filename + ".pdf")}>
        <Download size={15} /> Download PDF
      </button> : !current?.failed && <button type="button" className="btn btn-primary" disabled>Preparing PDF…</button>}
      <button type="button" className="btn" onClick={() => {
        setError(printDocument(sheetHtml(sheet, kind.noun, current?.link), filename) ? "" : "Download the PDF to print it.");
      }}><Printer size={15} /> Print</button>
      <ShareWork link={current?.link} title={sheet.title} subtitle={sheet.heading} noun={kind.noun}
        codeOpen={codeOpen} onCodeOpen={setCodeOpen} />
      <button type="button" className="btn" onClick={onEdit}>{editLabel}</button>
      {work.revisions.length > 1 && <label className="kept-revision">
        Revision <select className="select" value={revision.revision} onChange={event => onSelectRevision(Number(event.target.value))}>
          {[...work.revisions].reverse().map(entry => <option key={entry.revision} value={entry.revision}>
            {entry.revision}{entry.revision === latest?.revision ? " · Latest" : ""}
          </option>)}
        </select>
      </label>}
    </div>
    {error && <p role="alert">{error}</p>}
    <div className="kept-review-body">
      <article className="kept-paper sheet" aria-label={kind.noun}
        onClick={event => {
          if (!(event.target instanceof Element) || !event.target.closest(".work-code")) return;
          event.preventDefault();
          setCodeOpen(true);
        }}
        dangerouslySetInnerHTML={{ __html: sheetBody(sheet, kind.noun, current?.link) }} />
      {revision.revision === latest?.revision && <aside className="kept-review-aside">
        <OpenInWorkspace kind={kind} work={work} />
      </aside>}
    </div>
  </div>;
}
