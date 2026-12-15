import { useCallback, useEffect, useState } from "react";
import { createPortal } from "react-dom";
import {
  BomcadViewer3D, isLocalDirectCadFormat,
  type BomcadViewerLoadDetail, type BomcadViewerSelectDetail,
} from "../../components/BomcadViewer3D";
import { DrawerModal } from "../../components/DrawerModal";
import { countOf } from "../../lib/format";
import type { ThemeMode } from "../../types/domain";
import { boundsDimensionsMm, formatStudioDims } from "./dimensions";
import { ModelSpacing } from "./ModelSpacing";

export const previewFormats = ".step,.stp,.iges,.igs,.brep,.mesh,.stl,.glb";

function useModel(file: File) {
  const [model, setModel] = useState<{ bytes: Uint8Array; name: string }>();
  const [error, setError] = useState("");
  useEffect(() => {
    const invalid = "We couldn’t read a solid from this file. Check that the model opens in your CAD app and export it again.";
    if (!file.size) {
      setError("This file is empty. Choose a model with geometry.");
      return;
    }
    if (isLocalDirectCadFormat(file.name)) {
      let closed = false;
      file.arrayBuffer().then(buffer => {
        if (!closed) setModel({ bytes: new Uint8Array(buffer), name: file.name });
      }).catch(() => setError(invalid));
      return () => { closed = true; };
    }
    if (!/\.(step|stp|iges|igs|brep)$/i.test(file.name)) {
      setError("Choose a STEP, IGES, BREP, STL, GLB or Bomcad mesh file.");
      return;
    }
    const unavailable = "The model reader couldn’t start. Check your connection and reopen the file.";
    const worker = new Worker("./step/browser.js");
    worker.onmessage = ({ data }) => {
      worker.terminate();
      if (data.scene) setModel({ bytes: data.scene, name: file.name + ".mesh" });
      else setError(data.failed === "model" ? invalid : unavailable);
    };
    worker.onerror = () => { worker.terminate(); setError(unavailable); };
    worker.postMessage(file);
    return () => worker.terminate();
  }, [file]);
  return { model, error };
}

export function ModelPreview({ file, theme, onClose }: { file: File; theme: ThemeMode; onClose: () => void }) {
  const { model, error } = useModel(file);
  const [info, setInfo] = useState<BomcadViewerLoadDetail>();
  const [selection, setSelection] = useState<BomcadViewerSelectDetail>();
  const [unit, setUnit] = useState<"in" | "mm">("mm");
  const [inputUnit, setInputUnit] = useState<"m" | "mm" | "in" | undefined>(
    /\.glb$/i.test(file.name) ? "m" : /\.stl$/i.test(file.name) ? "mm" : undefined,
  );
  const size = boundsDimensionsMm(selection?.solid ? selection.bounds : info?.bounds);
  const loadCopy = useCallback(async () => {
    if (!model) throw Error("Missing model");
    return model.bytes.slice().buffer;
  }, [model]);

  return createPortal(
    <DrawerModal open onClose={onClose} variant="modal" width="xl" title={file.name}
      subtitle="On this device only" ariaLabel="Local model">
      {error ? <p role="alert">{error}</p> : !model ? <p role="status">Opening model…</p> : <>
        <BomcadViewer3D bytes={model.bytes} fileName={model.name} height="clamp(230px, 55dvh, 640px)"
          className="local-preview" inputUnit={inputUnit}
          theme={theme} onLoad={setInfo} selectedSolid={selection?.solid} onSelectSolid={setSelection} />
        {info && <div style={{ display: "flex", alignItems: "center", gap: 12, flexWrap: "wrap", paddingTop: 14 }}>
          <div style={{ flex: "1 1 190px", minWidth: 0, overflowWrap: "anywhere" }} aria-live="polite">
            <strong>{selection?.solid || (info.format === "glb" ? countOf(info.solids?.length ?? 0, "mesh", "meshes") : countOf(info.solids?.length ?? 0, "solid"))}</strong>
            {size && <div>{formatStudioDims(size, unit)} {unit}</div>}
          </div>
          {selection?.solid && <button className="btn" onClick={() => setSelection(undefined)}>Show all</button>}
          {inputUnit && <label>File units{" "}
            <select className="select" style={{ width: "auto" }} value={inputUnit}
              onChange={event => {
                setSelection(undefined);
                setInputUnit(event.target.value as "m" | "mm" | "in");
              }}>
              <option value="m">m</option><option value="mm">mm</option><option value="in">in</option>
            </select>
          </label>}
          <label>{inputUnit && "Display "}<select aria-label="Length unit" className="select" style={{ width: "auto" }} value={unit}
            onChange={event => setUnit(event.target.value === "mm" ? "mm" : "in")}>
            <option value="mm">mm</option><option value="in">in</option>
          </select></label>
        </div>}
        {/\.mesh$/i.test(model.name) && (info?.solids?.length ?? 0) > 1 &&
          <ModelSpacing name={file.name} load={loadCopy} />}
      </>}
    </DrawerModal>, document.body,
  );
}
