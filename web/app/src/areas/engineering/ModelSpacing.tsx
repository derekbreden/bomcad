import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Download, Ruler } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { BomcadViewer3D } from "../../components/BomcadViewer3D";
import { triggerBlobDownload } from "../../lib/format";
import { inBrowserSample } from "../../lib/browserSample";
import { useAppState } from "../../state/AppStateContext";
import type { TenantFileMeta } from "../../types/domain";
import type { Gap, Layout, Move, Reading } from "./clearance";
import { sameSolids, type LayoutRecord } from "./layoutRecord";
import { clampCenters } from "./monitorLayout";
import "./changeStudy.css";

export const monitorUrl = new URL("../../../../../examples/ranch-monitor/cad/ranch-monitor.mesh", import.meta.url).href;

const axes = ["X", "Y", "Z"];
const amount = (x: number) => x > 0 && x < .001 ? "<0.001" : Number(x.toFixed(3)).toString();
export function dimension(gap: Gap) {
  if (gap.intersection_volume_mm3 === null) return amount(gap.surface_distance_mm) + " mm surface distance · overlap unknown";
  if (gap.intersection_volume_mm3 > 0) return amount(gap.intersection_volume_mm3) + " mm³ overlap";
  return gap.clearance_mm === 0 ? "Touching" : gap.clearance_mm === null ? "Unknown" : amount(gap.clearance_mm) + " mm clear";
}

interface Response {
  id: number;
  layout?: Layout;
  reading?: Reading & { record: LayoutRecord };
  error?: string;
}

interface Props {
  name: string;
  fileId?: string;
  pair?: boolean;
  saved?: LayoutRecord;
  recorded?: string;
  initialMovingSolid?: string;
  load: () => Promise<ArrayBuffer>;
  actionHost?: HTMLElement | null;
  canSaveFitReport?: boolean;
  openOnMount?: boolean;
  onChange?: (text: string | null, record?: LayoutRecord) => void;
}

export function alignment(distance: number) {
  return distance === 0 ? "Aligned with the clamp holes" :
    "Each core sits " + amount(Math.abs(distance) / 2) + " mm off its clamp holes";
}

export function ModelSpacing({ name, load, fileId, onChange, recorded, saved, initialMovingSolid, pair = false, actionHost, canSaveFitReport = false, openOnMount = false }: Props) {
  const localFit = !pair && canSaveFitReport;
  const viewerHeight = pair ? 248 : 184;
  const [opened, setOpened] = useState(openOnMount || Boolean(initialMovingSolid));
  const [layout, setLayout] = useState<Layout>();
  const [move, setMove] = useState<Move>();
  const origin = pair ? clampCenters : 0;
  const [distance, setDistance] = useState(String(origin));
  const [original, setOriginal] = useState<ArrayBuffer>();
  const [view, setView] = useState("Two cores");
  const [last, setLast] = useState<Response["reading"]>();
  const samePair = last && move && last.move.moving === move.moving && last.move.fixed === move.fixed ? last : undefined;
  const reading = samePair && move && samePair.move.axis === move.axis && samePair.move.distance === move.distance ? samePair : undefined;
  const [error, setError] = useState("");
  const worker = useRef<Worker | undefined>(undefined);
  const request = useRef(0);
  const opening = useRef<{ text: string; layout?: LayoutRecord }>({ text: recorded ?? "", layout: saved });
  const section = useRef<HTMLElement>(null);
  const entry = useRef<HTMLButtonElement>(null);
  const entryReady = !!(last || error);
  const openingClearance = !!actionHost && opened && !entryReady;
  const showClearance = useCallback(() => {
    section.current?.scrollIntoView({ block: "start" });
    section.current?.focus({ preventScroll: true });
  }, []);

  useEffect(() => {
    if (!opened) return;
    setLayout(undefined);
    setMove(undefined);
    setLast(undefined);
    let cancelled = false;
    const start = async () => {
      const scene = await load();
      if (cancelled) return;
      const thread = new Worker(new URL("./clearance.worker.ts", import.meta.url), { type: "module" });
      worker.current = thread;
      thread.onerror = () => setError("Couldn’t start clearance measurement on this device.");
      thread.onmessage = ({ data }: MessageEvent<Response>) => {
        if (cancelled || request.current !== data.id) return;
        if (data.error) setError(data.error);
        if (data.layout) {
          setLayout(data.layout);
          const previous = opening.current.layout;
          const base = data.layout.move;
          const selected = !pair && initialMovingSolid ? data.layout.names.indexOf(initialMovingSolid) : -1;
          const initial = selected >= 0 && selected !== base.fixed ? { ...base, moving: selected } : base;
          const start = previous && previous.fileId === fileId && previous.pair === pair && sameSolids(data.layout, previous)
            ? previous.move : initial;
          setDistance(String(origin + start.distance));
          setMove(start);
        }
        if (data.reading) setLast(data.reading);
      };
      if (pair) setOriginal(scene.slice(0));
      thread.postMessage({ id: ++request.current, scene, pair, fileId }, [scene]);
    };
    start().catch(() => { if (!cancelled) setError("Couldn’t open the assembly for measurement."); });
    return () => {
      cancelled = true;
      worker.current?.terminate();
    };
  }, [opened, load, pair, origin, fileId, initialMovingSolid]);

  useEffect(() => {
    if (!move || !worker.current) return;
    const id = ++request.current;
    if (!Number.isFinite(move.distance)) return;
    const timer = setTimeout(() => worker.current?.postMessage({ id, move }), 160);
    return () => clearTimeout(timer);
  }, [move]);

  function adjust(values: Partial<Move>) {
    if (!move) return;
    const next = { ...move, ...values };
    setMove(next);
    setError("");
    if (pair) setView("Two cores");
    onChange?.(!pair && next.distance === 0 ? "" : null);
  }

  useEffect(() => {
    if (!layout || !reading) return;
    const { moving, fixed, distance, axis } = reading.move;
    if (pair) {
      onChange?.([name, "SP-CORE-01 × 2", amount(clampCenters + distance) + " mm centers",
        "Housing walls " + dimension(reading.after), alignment(distance)].join(" · "), reading.record);
      return;
    }
    const shift = layout.names[moving] + " " + axes[axis] + " " + (distance > 0 ? "+" : "") + distance + " mm";
    onChange?.(distance === 0 ? "" : [
      name, shift + " against " + layout.names[fixed], dimension(reading.before) + " → " + dimension(reading.after),
    ].join(" · "), distance ? reading.record : undefined);
  }, [reading, layout, name, pair, onChange]);

  useEffect(() => {
    if (layout && !actionHost) section.current?.scrollIntoView({ block: "nearest" });
  }, [layout, actionHost]);

  useEffect(() => {
    if (actionHost && opened && entryReady) showClearance();
  }, [actionHost, opened, entryReady, showClearance]);

  function changeDistance(value: string) {
    setDistance(value);
    adjust({ distance: value.trim() ? Number(value) - origin : NaN });
  }

  function downloadFitReport() {
    if (!reading || !layout || error) return;
    const { moving, fixed, axis, distance } = reading.move;
    const offset = (distance > 0 ? "+" : "") + distance + " mm " + axes[axis];
    const text = [
      "STEP fit check",
      "Local file · " + name,
      "Move solid · " + layout.names[moving],
      "Check against · " + layout.names[fixed],
      "Offset · " + offset,
      "Original · " + dimension(reading.before),
      "Proposed · " + dimension(reading.after),
    ].join("\n") + "\n";
    const model = name.replace(/\.(step|stp)$/i, "").replace(/[^\p{L}\p{N} ._-]+/gu, "-").trim().slice(0, 80);
    triggerBlobDownload(new Blob([text], { type: "text/plain;charset=utf-8" }), "Fit check - " + (model || "STEP model") + ".txt");
  }

  const fitReading = localFit && error ? undefined : reading;
  const currentGap = localFit && !error ? samePair?.before : fitReading?.before;
  const fitValues = <>
    <div>Current<strong>{currentGap ? dimension(currentGap) : "—"}</strong></div>
    <div>Proposed<strong className={fitReading?.after.intersection_volume_mm3 ? "study-clash" : ""}>
      {fitReading ? dimension(fitReading.after) : error ? "—" :
        move && Number.isFinite(move.distance) ? "Measuring…" : "Enter an offset."}
    </strong></div>
  </>;

  const clearanceAction = <button ref={actionHost ? entry : undefined} type="button" className="btn" disabled={openingClearance}
    aria-busy={openingClearance || undefined}
    aria-expanded={actionHost ? opened : undefined} onClick={() => {
      if (opened) showClearance();
      else {
        opening.current = { text: recorded || "", layout: saved };
        setOpened(true);
        if (pair || saved) onChange?.(null);
      }
    }}><Ruler size={14} /> {openingClearance ? "Opening clearance…" : opened ? "View clearance" : "Check clearance"}</button>;

  return <>
    {actionHost && createPortal(clearanceAction, actionHost)}
    {(!actionHost || opened || recorded) && <section className="study-model" ref={section}
      tabIndex={actionHost ? -1 : undefined} aria-label={actionHost ? "Model clearance" : undefined}>
      <div className="study-model-heading">
        <div>
          <h3>{pair ? "Two-core clearance" : "Model clearance"}</h3>
          <p>{pair ? "Two sealed cores on one clamp · Sample geometry" : name}</p>
        </div>
        {opened ?
          <button type="button" className="btn" onClick={() => {
            setOpened(false);
            setLayout(undefined);
            setMove(undefined);
            setLast(undefined);
            setError("");
            setOriginal(undefined);
            setView("Two cores");
            setDistance(String(origin));
            if (!reading) onChange?.(opening.current.text, opening.current.layout);
            if (actionHost) entry.current?.focus();
          }}>Close model</button> :
          !actionHost && clearanceAction}
      </div>
      {!opened && recorded && <p>Recorded clearance · {recorded} <button type="button" className="btn-link"
        onClick={() => onChange?.("")}>Remove</button></p>}
      {opened && layout && move && <>
        {!pair && <div className="study-solids">
          <label>Move solid
            <select className="select" value={move.moving} onChange={event => {
              const moving = Number(event.target.value);
              adjust({ moving, fixed: move.fixed === moving ? move.moving : move.fixed });
            }}>
              {layout.names.map((name, i) => <option key={i} value={i}>{name}</option>)}
            </select>
          </label>
          <label>Check against
            <select className="select" value={move.fixed} onChange={event => adjust({ fixed: Number(event.target.value) })}>
              {layout.names.map((name, i) => <option key={i} value={i} disabled={move.moving === i}>{name}</option>)}
            </select>
          </label>
          <label>Axis
            <select className="select" value={move.axis} onChange={event => adjust({ axis: Number(event.target.value) })}>
              {axes.map((name, i) => <option key={i} value={i}>{name}</option>)}
            </select>
          </label>
          <label>Offset (mm)
            <input className="input" type="number" step="0.1" value={distance} onChange={event => changeDistance(event.target.value)} />
          </label>
        </div>}
        {pair && <div className="study-model-heading">
          <div role="group" aria-label="View arrangement" className="study-offsets">
            {["One core", "Two cores", "Clamp"].map(label => <button key={label} type="button"
              className="btn" aria-pressed={view === label} onClick={() => setView(label)}>{label}</button>)}
          </div>
          <button className="btn-link" type="button" disabled={!reading} onClick={() => {
            if (reading) triggerBlobDownload(new Blob([reading.preview], { type: "application/octet-stream" }),
              "ranch-monitor-2-cores-" + amount(origin + reading.move.distance) + "mm.mesh");
          }}><Download size={13} /> Save layout</button>
        </div>}
        <div className="study-preview">
          <div className="study-viewer" aria-busy={!reading} style={localFit ? { minHeight: viewerHeight } : undefined}>
            {last && <BomcadViewer3D bytes={view === "One core" ? original : last.preview} fileName="preview.mesh"
              selectedSolid={!pair ? layout.names[last.move.moving] : view === "Clamp" ? layout.names[0] : null}
              moveDirection={!pair && last.move.moving === move.moving ? { solid: layout.names[move.moving], axis: move.axis } : undefined}
              keepView={!pair}
              xray={view === "Clamp"} hideBuiltinToolbar height={viewerHeight} />}
          </div>
          <div className={localFit ? "study-result study-fit-result" : "study-result"} aria-live="polite">
            {pair && <>
              <div>Housing walls · Two cores
                <strong className={reading?.after.intersection_volume_mm3 ? "study-clash" : ""}>
                  {reading ? dimension(reading.after) : "—"}
                </strong>
              </div>
              <label>Center spacing (mm)
                <input className="input" type="number" min="0.001" step="0.001" value={distance}
                  onChange={event => changeDistance(event.target.value)} />
              </label>
            </>}
            {!localFit && !pair && reading && fitValues}
            {!localFit && !error && !reading && <p>{Number.isFinite(move.distance) ? "Measuring…" : pair ? "Enter center spacing." : "Enter an offset."}</p>}
            {localFit && <button className="btn" type="button" disabled={!fitReading}
              onClick={downloadFitReport}><Download size={13} /> Save fit report</button>}
            <div className="study-offsets">
              <button className="btn" type="button" onClick={() => changeDistance(String((Number(distance) - 1).toFixed(3)))}>−1 mm</button>
              <button className="btn" type="button" onClick={() => changeDistance(String((Number(distance) + 1).toFixed(3)))}>+1 mm</button>
              <button className="btn" type="button" onClick={() => changeDistance(String(origin))}>{pair ? "Clamp centers" : "Reset"}</button>
            </div>
            {localFit && <div className="study-fit-values">{fitValues}</div>}
            {pair && reading && <p className={move.distance ? "study-clash" : undefined}>{alignment(move.distance)}.</p>}
          </div>
        </div>
      </>}
      {opened && !layout && !error && <p role="status">Opening model…</p>}
      {error && <p role="alert">{error}</p>}
    </section>}
  </>;
}

export async function loadModel(tenant: string, fileId: string) {
  if (!inBrowserSample) return bomcadApi.fetchBinary(bomcadApi.getCadModelUrl(tenant, fileId));
  const response = await fetch(monitorUrl);
  if (!response.ok) throw Error("Missing sample");
  return response.arrayBuffer();
}

export function LinkedModelSpacing({ file, ...props }: { file: TenantFileMeta } & Omit<Props, "name" | "load" | "fileId" | "canSaveFitReport">) {
  const { activeTenant } = useAppState();
  const load = useCallback(() => loadModel(activeTenant, file.file_id), [activeTenant, file.file_id]);
  return <ModelSpacing name={[file.filename, file.revision && "Rev " + file.revision].filter(Boolean).join(" · ")}
    fileId={file.file_id} load={load} {...props} />;
}
