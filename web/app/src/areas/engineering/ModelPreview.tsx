import { useCallback, useEffect, useState } from "react";
import { createPortal } from "react-dom";
import {
  BomcadViewer3D,
  type BomcadViewerLoadDetail, type BomcadViewerSelectDetail,
} from "../../components/BomcadViewer3D";
import { DrawerModal } from "../../components/DrawerModal";
import { countOf } from "../../lib/format";
import type { ThemeMode } from "../../types/domain";
import { boundsDimensionsMm, formatStudioDims } from "./dimensions";
import { ModelSpacing } from "./ModelSpacing";
import { readModel, type OpenedModel } from "./modelFile";
import type { ModelUnit } from "./geometryEngine";

export { previewFormats } from "./modelFile";

interface PreviewProps {
  file: File;
  theme: ThemeMode;
  onClose: () => void;
  onCompare?: (unit?: ModelUnit) => void;
}

export function ModelPreview({ file, theme, onClose, onCompare }: PreviewProps) {
  const [model, setModel] = useState<OpenedModel>();
  const [error, setError] = useState("");
  useEffect(() => {
    const controller = new AbortController();
    readModel(file, controller.signal).then(opened => {
      if (!controller.signal.aborted) setModel(opened);
    }).catch(error => {
      if (!controller.signal.aborted) setError(error instanceof Error ? error.message : "Couldn’t open this file.");
    });
    return () => controller.abort();
  }, [file]);
  const [info, setInfo] = useState<BomcadViewerLoadDetail>();
  const [selection, setSelection] = useState<BomcadViewerSelectDetail>();
  const [unit, setUnit] = useState<"in" | "mm">("mm");
  const [confirmedUnit, setConfirmedUnit] = useState(false);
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
          {onCompare && <button className="btn" onClick={() => onCompare(confirmedUnit ? inputUnit : undefined)}>Compare revisions</button>}
          {selection?.solid && <button className="btn" onClick={() => setSelection(undefined)}>Show all</button>}
          {inputUnit && <label>File units{" "}
            <select className="select" style={{ width: "auto" }} value={inputUnit}
              onChange={event => {
                setSelection(undefined);
                setConfirmedUnit(true);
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
