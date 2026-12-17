import { useEffect, useRef, useState } from "react";
import { FolderOpen } from "lucide-react";
import { workLink } from "../../kept/link";
import { OpenInWorkspace } from "../../kept/OpenInWorkspace";
import { SavedWork } from "../../kept/SavedWork";
import { ShareWork } from "../../kept/ShareWork";
import { useKeptWork, useWorkDrop } from "../../kept/useKeptWork";
import { newWork, sameFields } from "../../kept/work";
import { workbenchAsset } from "../../lib/workbenchAsset";
import { LocalModel } from "./ModelPreview";
import { mountPlate, size, title } from "./plate/drawing";
import { plates } from "./plate/plateWork";
import { PlateStudio } from "./plate/PlateStudio";
import motorBracketCover from "./motor-bracket-cover.png";
import "./publicCad.css";

function StepViewer() {
  const openingForMove = new URLSearchParams(window.location.search).has("move");
  const picker = useRef<HTMLInputElement>(null);
  const modelName = useRef<HTMLHeadingElement>(null);
  const sampleRequest = useRef<AbortController>(null);
  const [file, setFile] = useState<File>();
  const [error, setError] = useState("");
  const [dragging, setDragging] = useState(false);
  const [loading, setLoading] = useState(false);
  const [clearanceActions, setClearanceActions] = useState<HTMLDivElement | null>(null);
  useEffect(() => () => sampleRequest.current?.abort(), []);
  useEffect(() => {
    modelName.current?.focus({ preventScroll: true });
  }, [file]);

  function selectFile(files: FileList) {
    sampleRequest.current?.abort();
    setLoading(false);
    if (files.length !== 1 || !/\.(?:step|stp)$/i.test(files[0].name)) {
      setError("Choose one STEP file (.step or .stp).");
      return;
    }
    setError("");
    setFile(files[0]);
  }

  async function openSample() {
    const request = new AbortController();
    sampleRequest.current = request;
    setError("");
    setLoading(true);
    try {
      const response = await fetch(workbenchAsset("step/bracket.step"), { signal: request.signal });
      if (!response.ok) throw Error();
      const contents = await response.arrayBuffer();
      if (!request.signal.aborted) setFile(new File([contents], "Motor bracket.step", { type: "model/step" }));
    } catch {
      if (!request.signal.aborted) setError("Couldn’t open the motor bracket. Try again or choose your own file.");
    } finally {
      if (!request.signal.aborted) {
        sampleRequest.current = null;
        setLoading(false);
      }
    }
  }

  return <div className="public-step" data-open={!!file} data-dragging={dragging}
    onDragOver={event => {
      if (!event.dataTransfer.types.includes("Files")) return;
      event.preventDefault();
      event.dataTransfer.dropEffect = "copy";
      setDragging(true);
    }}
    onDragLeave={event => {
      if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) setDragging(false);
    }}
    onDrop={event => {
      event.preventDefault();
      setDragging(false);
      if (event.dataTransfer.files.length) selectFile(event.dataTransfer.files);
    }}>
    {!file && !openingForMove && <section className="public-step-practice" aria-labelledby="step-practice-heading">
      <img src={motorBracketCover} width={343} height={445} alt="Motor bracket with its cover highlighted in orange" />
      <div>
        <h2 id="step-practice-heading">Practice model</h2>
        <p>Motor bracket with a cover.</p>
        <button className="btn btn-primary" type="button" disabled={loading} onClick={() => void openSample()}>
          {loading ? "Opening practice model…" : "Open practice model"}
        </button>
      </div>
    </section>}
    <div className="public-step-opening">
      {file ? <h2 ref={modelName} tabIndex={-1}>{file.name}</h2> : <p>Drop a STEP file here. Your file stays on this device.</p>}
      <div className="public-step-actions">
        {file && <div ref={setClearanceActions} />}
        <button className={openingForMove && !file ? "btn btn-primary" : "btn"} type="button" onClick={() => picker.current?.click()}>
          <FolderOpen size={16} /> {file ? "Open another STEP file" : "Open STEP file"}
        </button>
      </div>
    </div>
    <input ref={picker} type="file" hidden aria-label="STEP file" accept=".step,.stp" onChange={event => {
      const files = event.currentTarget.files;
      if (files?.length) selectFile(files);
      event.currentTarget.value = "";
    }} />
    {error && <p className="public-step-error" role="alert">{error}</p>}
    {file && <LocalModel file={file} choosePart clearanceActionHost={clearanceActions} openClearance={openingForMove} />}
  </div>;
}

/** The mounting plate designer, keeping each plate on the device, in its design file, a link and its drawing's code. */
function PublicPlate() {
  const kept = useKeptWork([plates], plates, () => newWork(plates, mountPlate(true)));
  const [generation, setGeneration] = useState(0);
  const [link, setLink] = useState<string>();
  const [codeOpen, setCodeOpen] = useState(false);
  const [listing, setListing] = useState(false);
  const [issue, setIssue] = useState("");
  const work = kept.opened?.work;
  const current = useRef(work);
  current.current = work;
  useEffect(() => {
    if (!work) return;
    let live = true;
    void workLink(plates, work).then(next => { if (live) setLink(next); });
    return () => { live = false; };
  }, [work]);
  const open = async (input: File | string) => {
    setIssue("");
    const result = await kept.open(input).catch(() => undefined);
    if (!result) {
      setIssue("Choose a plate’s design file or shop drawing. A DXF opens from Open drawing.");
      return;
    }
    setListing(false);
    setGeneration(count => count + 1);
  };
  const holding = useWorkDrop(input => void open(input));
  if (!work) return <p className="tool-opening" role="status">Opening mounting plate designer…</p>;
  return <div className={holding ? "kept-holding" : undefined}>
    <div className="kept-toolbar">
      {listing
        ? <button type="button" className="btn" onClick={() => setListing(false)}>Back to current plate</button>
        : <button type="button" className="btn btn-ghost" onClick={() => setListing(true)}>Saved plates</button>}
    </div>
    {kept.unkept && <p className="kept-status" role="status">This plate couldn’t be kept on this device. Save the editable design to keep it.</p>}
    {kept.unread && <p className="kept-issue" role="alert">This link couldn’t be opened. Ask for the design file or a new link.</p>}
    {issue && <p className="kept-issue" role="alert">{issue}</p>}
    {listing ? <SavedWork kind={plates} detail={size} state={saved => saved.draft.material || "No material"} onOpen={saved => {
      kept.show(saved);
      setListing(false);
      setGeneration(count => count + 1);
    }} /> : <PlateStudio key={work.id + ":" + generation} initial={work.draft} record={work} paperLink={link}
      onChange={plate => {
        const before = current.current;
        if (before && plates.fields(plate) && !sameFields(plate, before.draft)) {
          void kept.keep({ ...before, draft: plate, updatedAt: new Date().toISOString() }, before);
        }
      }}
      onNew={plate => {
        void kept.keep(newWork(plates, plate));
        setGeneration(count => count + 1);
      }}
      share={<ShareWork link={link} title={title(work.draft)} subtitle={size(work.draft)} noun={plates.noun}
        codeOpen={codeOpen} onCodeOpen={setCodeOpen} />}
      workspaceEntry={<OpenInWorkspace kind={plates} work={work} />} />}
  </div>;
}

export function PublicCad({ tool }: { tool: "step-viewer" | "mounting-plate" }) {
  return tool === "step-viewer" ? <StepViewer /> : <PublicPlate />;
}
