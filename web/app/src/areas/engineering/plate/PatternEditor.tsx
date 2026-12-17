import { useRef, useState } from "react";
import { Check, FolderOpen } from "lucide-react";
import pumpFlange from "../../../data/Pump-flange.dxf?raw";
import { countOf } from "../../../lib/format";
import { mm, roundMm, title, type Plate } from "./drawing";
import { missingUnits } from "./dxf";
import { drawingFileTypes, readDrawing } from "./plateWork";
import { fitPattern, type Pattern } from "./mount";
import { Measure } from "./PlateFields";
import { PlatePlan } from "./PlatePlan";

export function PatternEditor({ plate, apply, cancel, invalid }: {
  invalid: boolean; plate: Plate; apply: (value: Plate, first?: string) => void; cancel: () => void;
}) {
  const picker = useRef<HTMLInputElement>(null);
  const [pattern, set] = useState<Pattern>({
    style: "circle", count: 4, pitch: roundMm(.7 * Math.min(plate.width, plate.height)),
    centerX: roundMm(plate.width / 2), centerY: roundMm(plate.height / 2), angle: 45,
    pin: 6, bore: 6.6, minGap: plate.fixture?.minClearance ?? .15, drill: true,
  });
  const [sourceFile, setSource] = useState<string>();
  const [error, setError] = useState("");
  const [reading, busy] = useState(false);
  const [ambiguous, setAmbiguous] = useState<File>();
  const result = fitPattern(plate, pattern);
  const { targets, offsets, added, failure } = result;
  const fromFile = pattern.style === "drawing";
  const changed = result.newPins > 0 || added.length > 0 || pattern.minGap !== plate.fixture?.minClearance;
  async function load(file: File, unit?: "mm" | "in", setup?: { angle: number; pin: number }) {
    setAmbiguous(undefined);
    setError("");
    busy(true);
    try {
      if (file.size > 4_000_000) throw Error("Choose a drawing under 4 MB.");
      const { plate: drawing } = await readDrawing(file, unit);
      if (!drawing.holes.length) throw Error("Choose a drawing with holes.");
      const groups = [...new Set(drawing.holes.map(h => h.diameter))].map(d =>
        drawing.holes.filter(h => h.diameter === d));
      const frequent = groups.sort((a, b) => b.length - a.length)[0];
      setSource(file.name);
      set({ ...pattern, style: "drawing", drawing, angle: 0, ...setup, ids: frequent.map(h => h.id), bore: frequent[0].diameter });
    } catch (e) {
      if (e instanceof Error && e.message === missingUnits) setAmbiguous(file);
      else setError(e instanceof Error ? e.message : "Open a DXF or plate design.");
    } finally { busy(false); }
  }
  return <>
    <div className="plate-line">
      <button type="button" className="btn-link" onClick={cancel}>← Back to plate</button>
      <span className="plate-push"/>
      <button type="button" className="btn" aria-pressed={!fromFile}
        onClick={() => {
          set({ ...pattern, style: "circle", count: 4, pitch: roundMm(.7 * Math.min(plate.width, plate.height)), angle: 45 });
          setError("");
          setAmbiguous(undefined);
        }}>Bolt circle</button>
      <button type="button" className="btn" aria-pressed={fromFile} disabled={reading} onClick={() => picker.current?.click()}>
        <FolderOpen size={15}/> Mating drawing
      </button>
      <input type="file" accept={drawingFileTypes} hidden ref={picker} aria-label="Choose mating drawing" onChange={e => {
        const file = e.target.files?.[0]; e.target.value = ""; if (file) void load(file);
      }}/>
    </div>
    {ambiguous && <div className="plate-line">{missingUnits}
      {(["mm", "in"] as const).map(u => <button type="button" className="btn" key={u}
        onClick={() => void load(ambiguous, u)}>{u === "mm" ? "Millimetres" : "Inches"}</button>)}
    </div>}
    {error && <p role="alert">{error}</p>}
    <div className="plate-work">
      <div className="plate-left">
        <div className="plate-stage">
          <PlatePlan plate={result.plate} pattern={{
            x: pattern.centerX, y: pattern.centerY, ids: added, pins: targets.map(t => t.id),
            pitch: fromFile ? undefined : pattern.pitch,
            outline: fromFile ? { width: pattern.drawing.width, height: pattern.drawing.height, angle: pattern.angle } : undefined,
          }}/>
        </div>
        <div className="plate-line">
          <span>Amber · {fromFile ? "Mating outline" : "Bolt circle"} and pins</span>
          <span className="plate-push"/>
          {!!added.length && <span>Green · {countOf(added.length, "new hole")}</span>}
        </div>
        <div className="plate-marks">
          <span>Existing holes <b>{plate.holes.length}</b></span>
          <span>Between holes <b>{Number.isFinite(result.nearest) ? mm(result.nearest, plate.minWall) : "—"}</b></span>
          <span>Radial gap <b>{result.gapText}</b></span>
        </div>
        <div aria-live="polite">
          {failure ? <span role="alert">{failure}</span> :
            <span className="plate-ok"><Check size={15}/> {changed ? countOf(offsets.length, "pin") + " aligned" : "The current pattern already fits"}</span>}
        </div>
      </div>
      <div className="plate-side">
        <strong>{fromFile ? sourceFile : "Bolt circle"} → {title(plate)}</strong>
        {fromFile ? <>
          <p>Choose the mating holes to line up. Their coordinates rotate about the center of the imported rectangle.</p>
          <div className="plate-targets">
            {pattern.drawing.holes.map(h => <label key={h.id}>
              <input type="checkbox" checked={pattern.ids.includes(h.id)} onChange={e => set({ ...pattern, ids: e.target.checked
                ? [...pattern.ids, h.id] : pattern.ids.filter(id => id !== h.id) })}/>
              {h.id} · Ø{h.diameter}
            </label>)}
          </div>
        </> : <>
          <p>Angles run counterclockwise from +X. Open a mating drawing to match a second part.</p>
          <button type="button" className="btn-link" disabled={reading} onClick={() =>
            void load(new File([pumpFlange], "Pump-flange.dxf"), undefined, { angle: 90, pin: 5 })}>
            Try a pump flange · Ø5 pins at 90°
          </button>
          <div className="plate-fields">
            <label>Pins<Measure label="Bolt count" minimum={2} value={pattern.count} change={count => set({ ...pattern, count })}/></label>
            <label>Pitch circle Ø<Measure label="Pitch circle diameter" value={pattern.pitch} change={pitch => set({ ...pattern, pitch })}/></label>
          </div>
        </>}
        <div className="plate-fields">
          <label>Center X<Measure label="Pattern X" minimum={-10000} value={pattern.centerX} change={centerX => set({ ...pattern, centerX })}/></label>
          <label>Center Y<Measure label="Pattern Y" minimum={-10000} value={pattern.centerY} change={centerY => set({ ...pattern, centerY })}/></label>
          <label>{fromFile ? "Rotate °" : "First pin °"}<Measure label="Angle" minimum={-360} value={pattern.angle} change={angle => set({ ...pattern, angle })}/></label>
        </div>
        <label className="plate-drill"><input type="checkbox" checked={pattern.drill}
          onChange={e => set({ ...pattern, drill: e.target.checked })}/> Add holes at missing centers</label>
        <div className="plate-fields">
          <label>Pin Ø<Measure label="Pin diameter" value={pattern.pin} change={pin => set({ ...pattern, pin })}/></label>
          {pattern.drill && <label>New hole Ø<Measure label="Hole diameter" value={pattern.bore} change={bore => set({ ...pattern, bore })}/></label>}
          <label>Min radial gap<Measure label="Minimum radial gap" minimum={plate.fixture?.minClearance ?? 0}
            value={pattern.minGap} change={minGap => set({ ...pattern, minGap })}/></label>
        </div>
        {!!offsets.length && <div className="plate-table plate-fit">
          <table aria-label="Aligned pins">
            <thead><tr>{fromFile && <th>Mate</th>}<th>Pin</th><th>X</th><th>Y</th><th>Hole</th><th>Min gap</th></tr></thead>
            <tbody>{offsets.map(({pin, id, source, gap}, i) =>
              <tr key={i} data-error={gap === undefined || gap < pattern.minGap - 1e-8 || gap <= 0}>
                {fromFile && <th>{source}</th>}
                <th>{pin.id}</th><td>{pin.x}</td><td>{pin.y}</td><td>{id ?? "—"}</td>
                <td>{gap === undefined ? "—" : mm(gap, pattern.minGap)}</td>
              </tr>)}</tbody>
          </table>
        </div>}
        <button type="button" className="btn btn-primary" disabled={invalid || !!failure || !changed || !!error || !!ambiguous || reading}
          onClick={() => apply(result.plate, added[0])}>Use pattern</button>
      </div>
    </div>
  </>;
}
