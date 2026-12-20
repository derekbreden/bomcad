import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { Download } from "lucide-react";
import {
  BomcadViewer3D,
  type BomcadViewerLoadDetail, type BomcadViewerSelectDetail,
} from "../../components/BomcadViewer3D";
import { DrawerModal } from "../../components/DrawerModal";
import { saveFile } from "../../kept/save";
import { countOf } from "../../lib/format";
import type { ThemeMode } from "../../types/domain";
import { boundsDimensionsMm, dimensionLabels, dimensionText, formatStudioDims, modelSizeText, type ModelSize } from "./dimensions";
import { exportMeshToStl, stlFileName, stlSummary, type StlUnit } from "./meshToStl";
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
  allowStlExport?: boolean;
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
  file, model, theme, onCompare, choosePart, allowStlExport, clearanceActionHost, openClearance, savedFit, savedSize, onSizeChange, fitActions, onFitChange,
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
  const [stlOpen, setStlOpen] = useState(false);
  const [stlUnit, setStlUnit] = useState<StlUnit>(savedSize?.unit ?? "mm");
  const [stlScopeAll, setStlScopeAll] = useState(false);
  const [stlNotice, setStlNotice] = useState("");
  const [stlError, setStlError] = useState("");
  const stlPanelRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (stlOpen) stlPanelRef.current?.scrollIntoView?.({ behavior: "smooth", block: "nearest" });
  }, [stlOpen]);
  const [inputUnit, setInputUnit] = useState<"m" | "mm" | "in" | undefined>(
    /\.glb$/i.test(file.name) ? "m" : /\.stl$/i.test(file.name) ? "mm" : undefined,
  );
  const size = boundsDimensionsMm(selection?.solid ? selection.bounds : info?.bounds);
  const loadCopy = useCallback(async () => model.bytes.slice().buffer, [model]);
  const solids = info?.solids ?? [];
  const isolated = hideOtherParts ? selection?.solid ?? null : null;
  const measurement = info && size ? { solid: selection?.solid ?? null, mm: size, unit, isolated: !!isolated, dimension } : undefined;
  const stlTargetSolid = !stlScopeAll ? selection?.solid ?? null : null;
  const stlInfo = useMemo(() => {
    if (!allowStlExport || !info) return undefined;
    try {
      return stlSummary(model.bytes, { name: model.name, inputUnit, solidName: stlTargetSolid });
    } catch {
      return undefined;
    }
  }, [allowStlExport, info, model, inputUnit, stlTargetSolid]);
  useEffect(() => {
    if (measurement) onSizeChange?.(measurement);
  }, [measurement, onSizeChange]);

  async function downloadStl() {
    setStlError("");
    setStlNotice("");
    try {
      const exported = exportMeshToStl(model.bytes, {
        name: model.name,
        inputUnit,
        unit: stlUnit,
        solidName: stlTargetSolid,
      });
      const name = stlFileName(file.name, stlUnit, solids.length > 1 ? stlTargetSolid : null);
      const saved = await saveFile(new Blob([exported.bytes], { type: "model/stl" }), name);
      if (saved) {
        setStlNotice(`Saved ${name} · ${exported.triangleCount.toLocaleString("en-US")} triangles`);
      }
    } catch (err) {
      setStlError(err instanceof Error ? err.message : "Couldn’t export STL.");
    }
  }

  return <>
    <div className="model-viewport">
      <BomcadViewer3D bytes={model.bytes} fileName={model.name} height={allowStlExport ? "clamp(230px, 46dvh, 520px)" : "clamp(230px, 55dvh, 640px)"}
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
      {allowStlExport && stlInfo && stlInfo.triangleCount > 0 && (
        <button type="button" className="btn" aria-expanded={stlOpen} onClick={() => {
          if (!stlOpen) {
            setStlUnit(unit);
            setStlScopeAll(false);
            setStlNotice("");
            setStlError("");
          }
          setStlOpen(open => !open);
        }}>
          <Download size={14} /> Export STL
        </button>
      )}
    </div>}
    {allowStlExport && stlOpen && stlInfo && stlInfo.triangleCount > 0 && (
      <div ref={stlPanelRef} className="local-model-stl" role="region" aria-label="Export STL">
        <div className="local-model-stl-facts">
          <strong className="local-model-stl-scope">
            {stlTargetSolid || (solids.length > 1
              ? `Whole model (${countOf(solids.length, "solid")})`
              : file.name.replace(/\.(?:step|stp)$/i, ""))}
          </strong>
          <span className="local-model-stl-meta">
            {stlInfo.boundsMm ? `${formatStudioDims(stlInfo.boundsMm, stlUnit)} ${stlUnit}` : "—"}
            {" · "}
            {stlInfo.triangleCount.toLocaleString("en-US")} {stlInfo.triangleCount === 1 ? "triangle" : "triangles"}
          </span>
        </div>
        <div className="local-model-stl-controls">
          {solids.length > 1 && selection?.solid && (
            <div className="local-model-stl-toggle" role="group" aria-label="STL export scope">
              <button type="button" className={!stlScopeAll ? "is-active" : undefined} onClick={() => { setStlScopeAll(false); setStlNotice(""); }}>
                Selected part
              </button>
              <button type="button" className={stlScopeAll ? "is-active" : undefined} onClick={() => { setStlScopeAll(true); setStlNotice(""); }}>
                Whole model
              </button>
            </div>
          )}
          <div className="local-model-stl-toggle" role="group" aria-label="STL unit">
            <button type="button" className={stlUnit === "mm" ? "is-active" : undefined} onClick={() => { setStlUnit("mm"); setStlNotice(""); }}>
              mm
            </button>
            <button type="button" className={stlUnit === "in" ? "is-active" : undefined} onClick={() => { setStlUnit("in"); setStlNotice(""); }}>
              in
            </button>
          </div>
          <button type="button" className="btn btn-primary" onClick={() => void downloadStl()}>
            <Download size={14} /> Download STL ({stlUnit})
          </button>
        </div>
        {stlNotice && <p className="local-model-stl-status" role="status">{stlNotice}</p>}
        {stlError && <p className="local-model-stl-error" role="alert">{stlError}</p>}
      </div>
    )}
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
