import { useCallback, useEffect, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import {
  BomcadViewer3D,
  type BomcadViewerLoadDetail, type BomcadViewerSelectDetail,
} from "../../components/BomcadViewer3D";
import { DrawerModal } from "../../components/DrawerModal";
import { countOf } from "../../lib/format";
import type { ThemeMode } from "../../types/domain";
import { boundsDimensionsMm, dimensionLabels, dimensionText, formatStudioDims, modelSizeText, type ModelSize } from "./dimensions";
import { ModelSpacing } from "./ModelSpacing";
import { readModel, type OpenedModel } from "./modelFile";
import type { ModelUnit } from "./geometryEngine";
import type { Gap } from "./clearance";
import type { LayoutRecord } from "./layoutRecord";
import "./localModel.css";

interface ModelProps {
  file: File;
  theme?: ThemeMode;
  onCompare?: (unit?: ModelUnit) => void;
  choosePart?: boolean;
  clearanceActionHost?: HTMLElement | null;
  openClearance?: boolean;
  /** The move checked earlier in this model, to show again. */
  savedFit?: LayoutRecord;
  savedSize?: ModelSize;
  onSizeChange?: (size: ModelSize) => void;
  /** What the tool offers beside the clearance, such as its fit report. */
  fitActions?: ReactNode;
  onFitChange?: (record?: LayoutRecord | null, before?: Gap) => void;
}

export function LocalModel({ file, ...props }: ModelProps) {
  const [opened, setOpened] = useState<{ file: File; model: OpenedModel } | { file: File; error: string }>();
  useEffect(() => {
    const controller = new AbortController();
    readModel(file, controller.signal).then(model => {
      if (!controller.signal.aborted) setOpened({ file, model });
    }).catch(error => {
      if (!controller.signal.aborted) {
        setOpened({ file, error: error instanceof Error ? error.message : "Couldn’t open this file." });
      }
    });
    return () => controller.abort();
  }, [file]);

  if (opened?.file !== file) return <p role="status">Opening model…</p>;
  if ("error" in opened) return <p role="alert">{opened.error}</p>;
  return <MeasuredModel file={file} model={opened.model} {...props} />;
}

function MeasuredModel({
  file, model, theme, onCompare, choosePart, clearanceActionHost, openClearance, savedFit, savedSize, onSizeChange, fitActions, onFitChange,
}: ModelProps & { model: OpenedModel }) {
  const [info, setInfo] = useState<BomcadViewerLoadDetail>();
  const [selection, setSelection] = useState<BomcadViewerSelectDetail | undefined>(
    savedSize?.solid ? { solid: savedSize.solid } : undefined);
  const [hideOtherParts, setHideOtherParts] = useState(savedSize?.isolated ?? false);
  const [unit, setUnit] = useState<"in" | "mm">(savedSize?.unit ?? "mm");
  const [openingMode] = useState<"measure" | "select">(savedSize?.dimension ? "measure" : "select");
  const [dimension, setDimension] = useState(savedSize?.dimension);
  const [hint, setHint] = useState<string>();
  const [confirmedUnit, setConfirmedUnit] = useState(false);
  const [inputUnit, setInputUnit] = useState<"m" | "mm" | "in" | undefined>(
    /\.glb$/i.test(file.name) ? "m" : /\.stl$/i.test(file.name) ? "mm" : undefined,
  );
  const size = boundsDimensionsMm(selection?.solid ? selection.bounds : info?.bounds);
  const loadCopy = useCallback(async () => model.bytes.slice().buffer, [model]);
  const solids = info?.solids ?? [];
  const isolated = hideOtherParts ? selection?.solid ?? null : null;
  const measurement = info && size ? { solid: selection?.solid ?? null, mm: size, unit, isolated: !!isolated, dimension } : undefined;
  useEffect(() => {
    if (measurement) onSizeChange?.(measurement);
  }, [measurement, onSizeChange]);

  return <>
    <div className="model-viewport">
      <BomcadViewer3D bytes={model.bytes} fileName={model.name} height="clamp(230px, 55dvh, 640px)"
        className="local-preview" inputUnit={inputUnit} mode={openingMode}
        theme={theme} onLoad={setInfo} selectedSolid={selection?.solid} isolatedSolid={choosePart ? isolated : undefined}
        measuredPoints={dimension?.points} onMeasure={onSizeChange && (reading => {
          setDimension(reading.dimension);
          setHint(reading.hint);
        })}
        onSelectSolid={detail => {
          if (detail.solid !== (selection?.solid ?? null)) setDimension(undefined);
          if (!isolated || detail.solid) setSelection(detail);
        }} />
      {(dimension || hint) && <output className="model-reading">
        {dimension ? <>{dimensionLabels[dimension.kind]} <strong>{dimensionText(dimension, unit)}</strong></> : hint}
      </output>}
    </div>
    {info && <div className="local-model-controls">
      <div className="local-model-size" aria-live="polite">
        <strong>{selection?.solid || (info.format === "glb" ? countOf(solids.length, "mesh", "meshes") : countOf(solids.length, "solid"))}</strong>
        {measurement && <div>{onSizeChange ? modelSizeText(measurement) : formatStudioDims(size, unit) + " " + unit}</div>}
      </div>
      {choosePart && solids.length > 1 && selection?.solid && <button type="button" className="btn"
        onClick={() => { setDimension(undefined); setHideOtherParts(!hideOtherParts); }}>
        {isolated ? "Show other parts" : "Hide other parts"}
      </button>}
      {onCompare && <button className="btn" onClick={() => onCompare(confirmedUnit ? inputUnit : undefined)}>Compare revisions</button>}
      {choosePart && solids.length > 1 ? <label>Part
        <select className="select" value={selection?.solid ?? ""} onChange={event => {
          const solid = event.currentTarget.value;
          setDimension(undefined);
          if (!solid) setHideOtherParts(false);
          setSelection(solid ? { solid } : undefined);
        }}>
          <option value="">Whole model</option>
          {solids.map(solid => <option key={solid}>{solid}</option>)}
        </select>
      </label> : selection?.solid && <button className="btn" onClick={() => setSelection(undefined)}>Show all</button>}
      {inputUnit && <label>File units
        <select className="select" value={inputUnit}
          onChange={event => {
            setSelection(undefined);
            setDimension(undefined);
            setConfirmedUnit(true);
            setInputUnit(event.target.value as ModelUnit);
          }}>
          <option value="m">m</option><option value="mm">mm</option><option value="in">in</option>
        </select>
      </label>}
      <label>{inputUnit && "Display "}<select aria-label="Length unit" className="select" value={unit}
        onChange={event => setUnit(event.target.value === "mm" ? "mm" : "in")}>
        <option value="mm">mm</option><option value="in">in</option>
      </select></label>
    </div>}
    {/\.mesh$/i.test(model.name) && solids.length > 1 ?
      <ModelSpacing name={file.name} load={loadCopy} actionHost={clearanceActionHost} saved={savedFit}
        initialMovingSolid={fitActions ? selection?.solid ?? undefined : undefined}
        openOnMount={openClearance || Boolean(savedFit)} fitActions={fitActions}
        onChange={onFitChange && ((text, record, before) => onFitChange(text === null ? null : record, before))} />
      : info && fitActions}
    {openClearance && info && solids.length === 1 && <p>Choose an assembly to check the clearance between two solids.</p>}
  </>;
}

export function ModelPreview({ onClose, ...props }: ModelProps & { onClose: () => void }) {
  return createPortal(
    <DrawerModal open onClose={onClose} variant="modal" width="xl" title={props.file.name}
      subtitle="On this device only" ariaLabel="Local model">
      <LocalModel {...props} />
    </DrawerModal>, document.body,
  );
}
