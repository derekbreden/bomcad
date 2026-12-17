import { useEffect, useRef, useState } from "react";
import { Download, FolderOpen } from "lucide-react";
import { formatShortDate } from "../../lib/format";
import { workLink } from "../../kept/link";
import { OpenInWorkspace } from "../../kept/OpenInWorkspace";
import { SavedWork } from "../../kept/SavedWork";
import { saveFile } from "../../kept/save";
import { ShareWork } from "../../kept/ShareWork";
import { sheetPdf, type Sheet } from "../../kept/sheet";
import { fileDigest, keepFile, keptFile } from "../../kept/store";
import { useKeptWork, useWorkDrop } from "../../kept/useKeptWork";
import { newWork, sameFields, type KeptWork } from "../../kept/work";
import { workbenchAsset } from "../../lib/workbenchAsset";
import { fitChecks, moveText, type FitCheck } from "./fitCheckWork";
import { LocalModel } from "./ModelPreview";
import { dimension } from "./ModelSpacing";
import { mountPlate, size, title } from "./plate/drawing";
import { plates } from "./plate/plateWork";
import { PlateStudio } from "./plate/PlateStudio";
import motorBracketCover from "./motor-bracket-cover.png";
import "./publicCad.css";

const isModel = (name: string) => /\.(?:step|stp)$/i.test(name);
const sizeText = (bytes: number) => bytes >= 1e6 ? (bytes / 1e6).toFixed(1) + " MB" : Math.max(1, Math.round(bytes / 1e3)) + " KB";

/** The fit check as paper: the model, the move and the clearance before and after. It carries the check, not the model. */
function fitSheet(work: KeptWork<FitCheck>): Sheet {
  const { model, layout, before } = work.draft;
  return {
    heading: ["Fit check", work.id, formatShortDate(work.updatedAt.slice(0, 10), true)].join(" · "),
    title: fitChecks.title(work.draft),
    lines: [model.name + " · " + sizeText(model.size)],
    figures: layout ? [
      { label: "Move", value: moveText(layout) },
      { label: "Check against", value: layout.fixed },
      { label: "Current", value: before ? dimension(before) : "—" },
      { label: "Proposed", value: dimension(layout.gap), strong: true },
    ] : [],
    sections: [{ heading: "Model fingerprint", text: "SHA-256 " + model.digest }],
  };
}

/**
 * The STEP viewer, keeping each model it opens on the device with the fit check made in it. A
 * fit check opened from its PDF or a link brings the move back once the same model is open.
 */
function StepViewer() {
  const openingForMove = new URLSearchParams(window.location.search).has("move");
  const kept = useKeptWork([fitChecks], fitChecks, () => newWork(fitChecks, { model: { name: "", size: 0, digest: "" } }));
  const picker = useRef<HTMLInputElement>(null);
  const modelName = useRef<HTMLHeadingElement>(null);
  const sampleRequest = useRef<AbortController>(null);
  const [file, setFile] = useState<{ id: string; model: File }>();
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(false);
  const [listing, setListing] = useState(false);
  const [link, setLink] = useState<string>();
  const [shareOpen, setShareOpen] = useState(false);
  const [clearanceActions, setClearanceActions] = useState<HTMLDivElement | null>(null);
  const work = kept.opened?.work;
  const current = useRef(work);
  current.current = work;
  const digest = work?.draft.model.digest;
  useEffect(() => () => sampleRequest.current?.abort(), []);
  useEffect(() => {
    modelName.current?.focus({ preventScroll: true });
  }, [file]);
  useEffect(() => {
    if (!work?.id || !digest || file?.id === work.id) return;
    let live = true;
    setFile(undefined);
    void keptFile(digest).then(model => { if (live && model) setFile({ id: work.id, model }); });
    return () => { live = false; };
  }, [work?.id, digest, file?.id]);
  useEffect(() => {
    if (!work || !digest) return;
    let live = true;
    void workLink(fitChecks, work).then(next => { if (live) setLink(next); });
    return () => { live = false; };
  }, [work, digest]);

  async function openModel(model: File) {
    sampleRequest.current?.abort();
    setLoading(false);
    setError("");
    setListing(false);
    const before = current.current;
    const fingerprint = await keepFile(model);
    if (before && before.draft.model.digest === fingerprint) {
      setFile({ id: before.id, model });
      return;
    }
    const fields = { model: { name: model.name, size: model.size, digest: fingerprint } };
    const next = before && !before.draft.model.digest ? { ...before, draft: fields, updatedAt: new Date().toISOString() } : newWork(fitChecks, fields);
    setFile({ id: next.id, model });
    await kept.keep(next, before && !before.draft.model.digest ? before : undefined);
  }

  async function open(input: File | string) {
    if (input instanceof File && isModel(input.name)) {
      await openModel(input);
      return;
    }
    if (input instanceof File && /\.(?:iges|igs|brep|stl|glb|mesh)$/i.test(input.name)) {
      setError("Choose one STEP file (.step or .stp).");
      return;
    }
    setError("");
    const result = await kept.open(input).catch(() => undefined);
    if (!result) setError("Choose a STEP file, or the PDF of a fit check saved here.");
    else setListing(false);
  }
  const holding = useWorkDrop(input => void open(input));

  async function openSample() {
    const request = new AbortController();
    sampleRequest.current = request;
    setError("");
    setLoading(true);
    try {
      const response = await fetch(workbenchAsset("step/bracket.step"), { signal: request.signal });
      if (!response.ok) throw Error();
      const contents = await response.arrayBuffer();
      if (!request.signal.aborted) await openModel(new File([contents], "Motor bracket.step", { type: "model/step" }));
    } catch {
      if (!request.signal.aborted) setError("Couldn’t open the motor bracket. Try again or choose your own file.");
    } finally {
      if (!request.signal.aborted) {
        sampleRequest.current = null;
        setLoading(false);
      }
    }
  }

  async function downloadReport() {
    if (!work) return;
    const pdf = await sheetPdf(fitSheet(work), fitChecks, work);
    await saveFile(pdf, "Fit check - " + (work.draft.model.name.replace(/\.(?:step|stp)$/i, "") || "STEP model") + ".pdf");
  }

  if (!work) return <p className="tool-opening" role="status">Opening step viewer…</p>;
  const model = file?.id === work.id ? file.model : undefined;
  const missing = Boolean(digest) && !model;
  const check = work.draft;
  return <div className="public-step" data-open={Boolean(model) || missing} data-dragging={holding}>
    <div className="kept-toolbar">
      {listing
        ? <button type="button" className="btn" onClick={() => setListing(false)}>Back to current model</button>
        : <button type="button" className="btn btn-ghost" onClick={() => setListing(true)}>Saved fit checks</button>}
    </div>
    {kept.unread && <p className="kept-issue" role="alert">This link couldn’t be opened. Ask for the fit check’s PDF or a new link.</p>}
    {listing ? <SavedWork kind={fitChecks} detail={saved => saved.model.name}
      state={saved => formatShortDate(saved.updatedAt.slice(0, 10), true)}
      onOpen={saved => { kept.show(saved); setListing(false); }} /> : <>
      {!model && !missing && !openingForMove && <section className="public-step-practice" aria-labelledby="step-practice-heading">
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
        {model ? <h2 ref={modelName} tabIndex={-1}>{model.name}</h2>
          : missing ? <div className="public-step-missing">
            <h2>{fitChecks.title(check)}</h2>
            <p>Open {check.model.name} to see this fit check. Only the same model opens it.</p>
            {check.layout && <p>{moveText(check.layout)} · {check.before ? dimension(check.before) + " → " : ""}{dimension(check.layout.gap)}</p>}
          </div>
          : <p>Drop a STEP file here. Your file stays on this device.</p>}
        <div className="public-step-actions">
          {model && <div ref={setClearanceActions} />}
          {model && <ShareWork link={link} title={fitChecks.title(check)} subtitle={check.model.name} noun={fitChecks.noun}
            code={false} codeOpen={shareOpen} onCodeOpen={setShareOpen} />}
          <button className={(openingForMove || missing) && !model ? "btn btn-primary" : "btn"} type="button" onClick={() => picker.current?.click()}>
            <FolderOpen size={16} /> {model ? "Open another STEP file" : missing ? "Open " + check.model.name : "Open STEP file"}
          </button>
        </div>
      </div>
      <input ref={picker} type="file" hidden aria-label="STEP file" accept=".step,.stp" onChange={event => {
        const chosen = [...event.currentTarget.files ?? []];
        event.currentTarget.value = "";
        const [model] = chosen;
        if (!model) return;
        if (chosen.length !== 1 || !isModel(model.name)) {
          setError("Choose one STEP file (.step or .stp).");
          return;
        }
        void (async () => {
          if (missing && await fileDigest(model) !== digest) {
            setError(`${model.name} isn’t the model this fit check measured. Open ${check.model.name} as it was checked.`);
            return;
          }
          await openModel(model);
        })();
      }} />
      {error && <p className="public-step-error" role="alert">{error}</p>}
      {model && <LocalModel key={work.id} file={model} choosePart clearanceActionHost={clearanceActions}
        openClearance={openingForMove} savedFit={check.layout}
        fitActions={<button className="btn" type="button" onClick={() => void downloadReport()}><Download size={13} /> Download PDF</button>}
        onFitChange={(layout, before) => {
          const now = current.current;
          if (!now) return;
          const draft: FitCheck = { model: now.draft.model, ...(layout && { layout }), ...(layout && before && { before }) };
          if (!sameFields(draft, now.draft)) void kept.keep({ ...now, draft, updatedAt: new Date().toISOString() }, now);
        }} />}
      {model && <OpenInWorkspace kind={fitChecks} work={work} files={async () => [model]} />}
    </>}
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
