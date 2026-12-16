import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ArrowLeftRight, FileBox, FolderOpen } from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import type { TenantFileMeta, ThemeMode } from "../../types/domain";
import type { ModelUnit, Pair } from "./geometryEngine";
import { previewFormats } from "./modelFile";
import { examples, fileLabel, openExample, localRevision, revisionBytes, type RevisionFile } from "./revisionFiles";
import { type Fit, type Review, type ReviewReply, type ReviewRequest } from "./revisionAnalysis";
import { RevisionResults } from "./RevisionResults";
import "./revisionCompare.css";

interface Props {
  earlier?: RevisionFile;
  tenant: string;
  vault: TenantFileMeta[];
  theme: ThemeMode;
  onClose: () => void;
}

type Slot = "Earlier" | "Later";

function Source({ slot, file, vault, onPick, onFiles }: {
  slot: Slot;
  file?: RevisionFile;
  vault: TenantFileMeta[];
  onPick: (file: RevisionFile) => void;
  onFiles: (files: FileList) => void;
}) {
  const picker = useRef<HTMLInputElement>(null);
  const local = file?.source instanceof File;
  const [over, setOver] = useState(false);
  return (
    <div className="revision-file" data-full={!!file} data-over={over} onDragOver={event => {
      event.preventDefault();
      setOver(true);
    }} onDragLeave={() => setOver(false)} onDrop={event => {
      event.preventDefault();
      setOver(false);
      onFiles(event.dataTransfer.files);
    }}>
      <button className="revision-picker" type="button" onClick={() => picker.current?.click()}
        title={file ? fileLabel(file) : "Open a file on this device"}>
        {file ? <FileBox size={20} /> : <FolderOpen size={22} />}
        <span><small>{slot}{file && (local ? " · On device" : " · Vault")}</small>
          <strong>{file ? fileLabel(file) : "Choose or drop a model"}</strong></span>
      </button>
      <input hidden ref={picker} type="file" multiple accept={previewFormats} aria-label={slot + " model file"}
        onChange={event => {
          if (event.currentTarget.files) onFiles(event.currentTarget.files);
          event.currentTarget.value = "";
        }} />
      {file && (file.unit || file.unitsRequired) && <label>File units
        <select aria-label={slot + " file units"} className="select" value={file.unit ?? ""}
          onChange={e => onPick({ ...file, unit: e.target.value as ModelUnit })}>
          {!file.unit && <option value="">Choose</option>}
          <option value="mm">mm</option><option value="in">in</option><option value="m">m</option>
        </select>
      </label>}
      {vault.length > 0 && <select aria-label={slot + " vault model"} className="select revision-vault" value=""
        onChange={event => {
          const model = vault.find(f => f.file_id === event.target.value);
          if (model) onPick(localRevision(model));
        }}>
        <option value="">{file ? "Vault" : "From vault"}</option>
        {vault.map(model => <option value={model.file_id} key={model.file_id}>
          {fileLabel({ source: model })}{model.linked_entity_id ? " · " + model.linked_entity_id : ""}
        </option>)}
      </select>}
    </div>
  );
}

export function RevisionCompare({ earlier, vault, theme, tenant, onClose }: Props) {
  const [files, setFiles] = useState<{ Earlier?: RevisionFile; Later?: RevisionFile }>(() => ({
    Earlier: earlier && localRevision(earlier.source, earlier.unit),
  }));
  const [loadingExample, setLoadingExample] = useState(false);
  async function example() {
    setLoadingExample(true);
    try {
      const [Earlier, Later] = await Promise.all(examples.map(openExample));
      setFiles(current => current === files ? { Earlier, Later } : current);
    } catch {
      setError("Couldn’t load the example. You can still choose files on this device.");
    } finally {
      setLoadingExample(false);
    }
  }
  const [error, setError] = useState("");
  const [review, setReview] = useState<Review>();
  const [checks, setChecks] = useState<Fit[]>([]);
  const [measuringError, setMeasuringError] = useState("");
  const task = useRef<Worker | null>(null);
  const left = files.Earlier, right = files.Later;
  const needsUnit = (!!left?.unitsRequired && !left.unit) || (!!right?.unitsRequired && !right.unit);
  const pending = !!left && !!right && !needsUnit;
  function pick(slot: Slot, file: RevisionFile) {
    setFiles({ ...files, [slot]: file });
  }
  function pickFiles(slot: Slot, source: FileList) {
    if (source.length === 1) pick(slot, localRevision(source[0]));
    if (source.length === 2) setFiles({ Earlier: localRevision(source[0]), Later: localRevision(source[1]) });
    if (source.length > 2) setError("Choose just two models to compare.");
  }

  useEffect(() => {
    setError("");
    setMeasuringError("");
    setReview(undefined);
    if (!left || !right || !pending) return;
    const worker = new Worker(new URL("./revisions.worker.ts", import.meta.url), { type: "module" });
    task.current = worker;
    const controller = new AbortController();
    const { signal } = controller;
    worker.onmessage = ({ data }: MessageEvent<ReviewReply>) => {
      if (signal.aborted) return;
      if ("review" in data) {
        setChecks([]);
        setReview(data.review);
      } else if ("fit" in data) {
        setMeasuringError("");
        setChecks(previous => previous.some(f => f.part === data.fit.part && f.neighbor === data.fit.neighbor)
          ? previous : [...previous, data.fit]);
      } else if (data.measuring) setMeasuringError(data.error);
      else setError(data.error);
    };
    worker.onerror = () => setError("The comparison couldn’t run. Try a smaller assembly or reopen the files.");
    async function open(file: RevisionFile, slot: Slot) {
      try {
        return await revisionBytes(tenant, file, signal);
      } catch (err) {
        throw Error(slot + " · " + fileLabel(file) + " — " + (err instanceof Error ? err.message : "Couldn’t read this file."));
      }
    }
    void (async () => {
      const a = await open(left, "Earlier");
      signal.throwIfAborted();
      const b = await open(right, "Later");
      signal.throwIfAborted();
      worker.postMessage({ open: [a, b] } satisfies ReviewRequest, [a.bytes, b.bytes]);
    })().catch(error => { if (!signal.aborted) setError(error.message); });
    return () => {
      task.current = null;
      controller.abort();
      worker.terminate();
    };
  }, [left, right, pending, tenant]);

  function match(pairs: Pair[]) {
    setReview(undefined);
    setMeasuringError("");
    task.current?.postMessage({ pairs } satisfies ReviewRequest);
  }
  const measure = useCallback((part: string, neighbor: string) => {
    setMeasuringError("");
    task.current?.postMessage({ part, neighbor } satisfies ReviewRequest);
  }, []);
  return createPortal(
    <DrawerModal open onClose={onClose} variant="modal" width="wide" title="Compare revisions"
      subtitle="Local files stay on this device. Both models use their original coordinates.">
      <div className="revision-review">
        <div className="revision-files">
          <Source slot="Earlier" file={left} vault={vault} onPick={f => pick("Earlier", f)}
            onFiles={files => pickFiles("Earlier", files)} />
          <button type="button" className="btn btn-icon" title="Swap revisions" aria-label="Swap revisions"
            disabled={!left && !right} onClick={() => setFiles({ Earlier: right, Later: left })}>
            <ArrowLeftRight size={15} />
          </button>
          <Source slot="Later" file={right} vault={vault} onPick={f => pick("Later", f)}
            onFiles={files => pickFiles("Later", files)} />
        </div>
        {error ? <p role="alert">{error}</p> : needsUnit ?
          <p role="status">STL files don’t specify units. Choose the units used for export.</p> :
          !pending ? <>
            <p>STEP, IGES, BREP, STL, GLB or Bomcad mesh. Drop both files together or choose them separately.</p>
            <div className="revision-example">
              <div><strong>Try a motor bracket</strong>
                <p>Check a new carriage position and a thicker cover.</p>
                <div>{examples.map((model, i) => <a key={model.href} href={model.href} download={model.name}>
                  Download {i ? "B" : "A"} · STEP</a>)}</div>
              </div>
              <button className="btn btn-primary" type="button" data-testid="compare-motor-bracket"
                disabled={loadingExample} onClick={() => void example()}>
                {loadingExample ? "Opening…" : "Compare motor bracket"}
              </button>
            </div>
          </> :
          !review ? <p role="status">Measuring both models…</p> : left && right &&
          <RevisionResults review={review} left={left} right={right} theme={theme}
            onMatch={match} onMeasure={measure} checks={checks} measuringError={measuringError} />}
      </div>
    </DrawerModal>, document.body,
  );
}
