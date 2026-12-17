import { useEffect, useState } from "react";
import { createPortal, flushSync } from "react-dom";
import { Box, Download, Printer } from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import { BomcadViewer3D } from "../../../components/BomcadViewer3D";
import { countOf, triggerBlobDownload } from "../../../lib/format";
import { readModel, type OpenedModel } from "../modelFile";
import { workCodeHtml } from "../../../kept/paper";
import type { KeptWork } from "../../../kept/work";
import { cuttingProblem, drawingName, mm, plateChecks, revisions, roundMm, size, title, type Plate, wall } from "./drawing";
import { plateDxf } from "./dxf";
import { solidStep } from "./step";
import { designFile, plates } from "./plateWork";
import { PlatePlan } from "./PlatePlan";
import "./plate.css";
import "../../../kept/kept.css";

type Job = { qty: number; label?: string; approval?: string; verify?: () => Promise<void> };
type Format = "step" | "dxf" | "design" | "print";

/** Downloads the plate as a STEP solid, a DXF cut profile, or its editable design, the plate's kept record. */
export function download(plate: Plate, format: Exclude<Format, "print">, record?: KeptWork<Plate>) {
  if (format === "design") {
    const file = designFile(plate, record);
    triggerBlobDownload(file, file.name);
    return;
  }
  const content = format === "step" ? solidStep(plate) : plateDxf(plate);
  triggerBlobDownload(new Blob([content], { type: format === "step" ? "model/step" : "image/vnd.dxf" }), drawingName(plate) + "." + format);
}

export function PlateSolid({ plate }: { plate: Plate }) {
  const [model, setModel] = useState<OpenedModel>();
  const [error, setError] = useState("");
  useEffect(() => {
    const controller = new AbortController();
    setModel(undefined);
    setError("");
    const timer = setTimeout(async () => {
      try {
        const file = new File([solidStep(plate)], drawingName(plate) + ".step");
        const opened = await readModel(file, controller.signal);
        if (!controller.signal.aborted) setModel(opened);
      } catch (error) {
        if (!controller.signal.aborted) setError(error instanceof Error ? error.message : "Couldn’t generate the model.");
      }
    }, 150);
    return () => { clearTimeout(timer); controller.abort(); };
  }, [plate]);
  return model ? <BomcadViewer3D bytes={model.bytes} fileName={model.name} height="clamp(200px, min(42vh, 60vw), 465px)" hideBuiltinToolbar />
    : <p className="plate-loading" role="status">{error || "Opening the STEP solid…"}</p>;
}

/**
 * The link the drawing prints. A browser keeps no link from a printed page back to that same page,
 * and the drawing prints from the designer's own page, so its link names the page with an empty
 * query.
 */
const printedLink = (link: string) => link.replace("#", "?#");

export function WorkSheet({ plate, job, link }: { plate: Plate; job: Job; link?: string }) {
  const { edge, web } = plateChecks(plate);
  return <article className="plate-sheet">
    <header>
      <div><h2>{plate.name}</h2><span>{job.label || "Mounting plate"} · {plate.material || "Material unspecified"}</span></div>
      <div><strong>Drawing {plate.revision}</strong><span>{countOf(job.qty, "plate")}</span></div>
    </header>
    <div className="plate-stamp">{job.approval || "Draft · For review"} · All dimensions in mm · Do not scale</div>
    <PlatePlan plate={plate} sheet />
    <div className="plate-strip">
      <b>{size(plate)}</b><span>{mm(edge)} minimum edge</span>
      {Number.isFinite(web) && <span>{mm(web)} between holes</span>}
    </div>
    <p>Through holes · Centers from bottom left on the top face. X right, Y up.</p>
    <table>
      <thead><tr><th>Hole</th><th>X</th><th>Y</th><th>Ø through</th><th>To edge</th></tr></thead>
      <tbody>{plate.holes.map(h =>
        <tr key={h.id}><th>{h.id}</th><td>{h.x}</td><td>{h.y}</td><td>{h.diameter}</td><td>{roundMm(wall(h, plate))}</td></tr>)}</tbody>
    </table>
    <footer>{title(plate)} · {job.label || "Nominal dimensions"} · {job.approval || "Draft"}</footer>
    {link && <div dangerouslySetInnerHTML={{ __html: workCodeHtml(plates.noun, printedLink(link)) }} />}
  </article>;
}

export function PlateOutput({ plate, job, close, record, link }: {
  plate: Plate; job: Job; close: () => void;
  /** The plate's kept record and the link its drawing carries, in the tool that keeps it. */
  record?: KeptWork<Plate>; link?: string;
}) {
  const [printing, setPrinting] = useState(false);
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState("");
  const [solid, setSolid] = useState(false);
  const problem = cuttingProblem(plate);
  async function take(format: Format) {
    if (checking || error || problem) return;
    setChecking(true);
    try {
      await job.verify?.();
      if (format === "print") {
        flushSync(() => setPrinting(true));
        window.print();
      } else download(plate, format, record);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Check the drawing and try again.");
    } finally { setChecking(false); }
  }
  useEffect(() => {
    const clear = () => setPrinting(false);
    const print = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "p") { e.preventDefault(); void take("print"); }
    };
    window.addEventListener("afterprint", clear);
    window.addEventListener("keydown", print);
    return () => { window.removeEventListener("afterprint", clear); window.removeEventListener("keydown", print); };
  });
  return createPortal(<>
    <DrawerModal open variant="modal" title="Plate drawing" subtitle={title(plate)} width="lg" onClose={close}
      footer={!problem && !error && <div className="plate-tools">
        <button type="button" className="btn" disabled={checking} onClick={() => setSolid(!solid)}>
          <Box size={14}/>{solid ? "Drawing" : "3D solid"}
        </button>
        <button type="button" className="btn" disabled={checking} onClick={() => void take("design")}>Design file</button>
        <button type="button" className="btn" disabled={checking} onClick={() => void take("dxf")}>DXF</button>
        <button type="button" className="btn" disabled={checking} onClick={() => void take("step")}><Download size={14}/> STEP</button>
        <button type="button" className="btn btn-primary" disabled={checking} onClick={() => void take("print")}><Printer size={14}/> Print</button>
      </div>}>
      {problem || error ? <p role="alert">{problem || error}</p> :
        solid ? <PlateSolid plate={plate}/> : <WorkSheet plate={plate} job={job} link={link}/>}
    </DrawerModal>
    {printing && <div className="plate-print"><WorkSheet plate={plate} job={job} link={link}/></div>}
  </>, document.body);
}

export function PlateLink({ plate, job, label = "Open plate drawing" }: { plate: Plate; job: Job; label?: string }) {
  const [open, setOpen] = useState(false);
  const problem = cuttingProblem(plate);
  if (problem) return <p role="alert">{problem}</p>;
  return <>
    <button type="button" className="btn" onClick={() => setOpen(true)}>{label}</button>
    {open && <PlateOutput plate={plate} job={job} close={() => setOpen(false)}/>}
  </>;
}

export function PlateBrief({ plate, job, previous, viewLabel }: { plate: Plate; job: Job; previous?: Plate; viewLabel?: string }) {
  const problem = cuttingProblem(plate);
  if (problem) return <p role="alert">{problem}</p>;
  const edits = previous ? revisions(previous, plate) : [];
  return <section className="plate-brief" aria-label="Plate proposal">
    <div><strong>{title(plate)} · {plate.material}</strong>
      <span>{size(plate)} · {countOf(plate.holes.length, "through hole")}</span>
      {edits.length > 0 && <ul>{edits.map((v, i) => <li key={i}>{v}</li>)}</ul>}
    </div>
    <PlateLink plate={plate} job={job} label={viewLabel}/>
  </section>;
}
