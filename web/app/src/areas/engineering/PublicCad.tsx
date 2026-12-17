import { useEffect, useRef, useState } from "react";
import { FolderOpen } from "lucide-react";
import { workbenchAsset } from "../../lib/workbenchAsset";
import { LocalModel } from "./ModelPreview";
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

export function PublicCad({ tool }: { tool: "step-viewer" | "mounting-plate" }) {
  if (tool === "step-viewer") return <StepViewer />;
  return <PlateStudio workspaceEntry={<details className="workspace-entry">
    <summary>Use this design with a BOM</summary>
    <p>Save the editable design, then open that file in your workspace to choose an assembly and price the build.</p>
    <form data-workspace-route="engineering/parts?tab=plate&open=design" data-workspace-start="plate" data-workspace-studio="cad">
      <label>Workspace address<input name="address" type="text" inputMode="url" placeholder="shop.example.com" required/></label>
      <button type="submit" className="btn btn-primary">Open drawing in workspace</button>
      <span role="status"/>
    </form>
  </details>}/>;
}
