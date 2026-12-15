import { useCallback, useEffect, useRef, useState } from "react";
import { Ruler } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { BomcadViewer3D } from "../../components/BomcadViewer3D";
import { inBrowserSample } from "../../lib/browserSample";
import { useAppState } from "../../state/AppStateContext";
import type { TenantFileMeta } from "../../types/domain";
import type { Gap, Layout, Move, Reading } from "./clearance";
import "./changeStudy.css";

const axes = ["X", "Y", "Z"];
const amount = (x: number) => x > 0 && x < .001 ? "<0.001" : Number(x.toFixed(3)).toString();
function dimension(gap: Gap) {
  if (gap.intersection_volume_mm3 === null) return amount(gap.surface_distance_mm) + " mm surface distance · overlap unknown";
  if (gap.intersection_volume_mm3 > 0) return amount(gap.intersection_volume_mm3) + " mm³ overlap";
  return gap.clearance_mm === 0 ? "Touching" : gap.clearance_mm === null ? "Unknown" : amount(gap.clearance_mm) + " mm clear";
}

interface Response {
  id: number;
  layout?: Layout;
  reading?: Reading;
  error?: string;
}

interface Props {
  name: string;
  load: () => Promise<ArrayBuffer>;
  onChange?: (text: string | null) => void;
}

export function ModelSpacing({ name, load, onChange }: Props) {
  const [opened, setOpened] = useState(false);
  const [layout, setLayout] = useState<Layout>();
  const [move, setMove] = useState<Move>();
  const [distance, setDistance] = useState("0");
  const [last, setLast] = useState<Reading>();
  const reading = last && move && last.move.moving === move.moving && last.move.fixed === move.fixed &&
    last.move.axis === move.axis && last.move.distance === move.distance ? last : undefined;
  const [error, setError] = useState("");
  const worker = useRef<Worker | undefined>(undefined);
  const request = useRef(0);
  const section = useRef<HTMLElement>(null);

  useEffect(() => {
    if (!opened) return;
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
          setMove(data.layout.move);
        }
        if (data.reading) setLast(data.reading);
      };
      thread.postMessage({ id: ++request.current, scene }, [scene]);
    };
    start().catch(() => { if (!cancelled) setError("Couldn’t open the assembly for measurement."); });
    return () => {
      cancelled = true;
      worker.current?.terminate();
    };
  }, [opened, load]);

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
    onChange?.(next.distance === 0 ? "" : null);
  }

  useEffect(() => {
    if (!layout || !reading) return;
    const { moving, fixed, distance, axis } = reading.move;
    const shift = layout.names[moving] + " " + axes[axis] + " " + (distance > 0 ? "+" : "") + distance + " mm";
    onChange?.(distance === 0 ? "" : [
      name, shift + " against " + layout.names[fixed], dimension(reading.before) + " → " + dimension(reading.after),
    ].join(" · "));
  }, [reading, layout, name, onChange]);

  useEffect(() => {
    if (layout) section.current?.scrollIntoView({ block: "nearest" });
  }, [layout]);

  function changeDistance(value: string) {
    setDistance(value);
    adjust({ distance: value.trim() ? Number(value) : NaN });
  }

  return (
    <section className="study-model" ref={section}>
      <div className="study-model-heading">
        <div>
          <h3>Model clearance</h3>
          <p>{name}</p>
        </div>
        {opened ?
          <button type="button" className="btn" onClick={() => {
            setOpened(false);
            setLayout(undefined);
            setMove(undefined);
            setLast(undefined);
            setError("");
            setDistance("0");
            onChange?.("");
          }}>Close model</button> :
          <button type="button" className="btn" onClick={() => setOpened(true)}>
            <Ruler size={14} /> Check clearance
          </button>}
      </div>
      {opened && layout && move && <>
        <div className="study-solids">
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
        </div>
        <div className="study-preview">
          <div className="study-viewer" aria-busy={!reading}>
            {last && <BomcadViewer3D bytes={last.preview} fileName="preview.mesh" selectedSolid={layout.names[last.move.moving]}
              hideBuiltinToolbar height={184} />}
          </div>
          <div className="study-result" aria-live="polite">
            {reading && <>
              <div>Current<strong>{dimension(reading.before)}</strong></div>
              <div>Proposed<strong className={reading.after.intersection_volume_mm3 ? "study-clash" : ""}>
                {dimension(reading.after)}
              </strong></div>
            </>}
            {!error && !reading && <p>{Number.isFinite(move.distance) ? "Measuring…" : "Enter an offset."}</p>}
            <div className="study-offsets">
              <button className="btn" type="button" onClick={() => changeDistance(String((Number(distance) - 1).toFixed(3)))}>−1 mm</button>
              <button className="btn" type="button" onClick={() => changeDistance(String((Number(distance) + 1).toFixed(3)))}>+1 mm</button>
              <button className="btn" type="button" onClick={() => changeDistance("0")}>Reset</button>
            </div>
          </div>
        </div>
      </>}
      {opened && !layout && !error && <p role="status">Opening model…</p>}
      {error && <p role="alert">{error}</p>}
    </section>
  );
}

export function LinkedModelSpacing({ file, onChange }: { file: TenantFileMeta; onChange?: Props["onChange"] }) {
  const { activeTenant } = useAppState();
  const load = useCallback(async () => {
    if (inBrowserSample) {
      const response = await fetch("../viewer/pump-mount.mesh");
      if (!response.ok) throw Error("Missing sample");
      return response.arrayBuffer();
    }
    return bomcadApi.fetchBinary(bomcadApi.getCadModelUrl(activeTenant, file.file_id));
  }, [activeTenant, file.file_id]);
  return <ModelSpacing name={[file.filename, file.revision && "Rev " + file.revision].filter(Boolean).join(" · ")}
    load={load} onChange={onChange} />;
}
