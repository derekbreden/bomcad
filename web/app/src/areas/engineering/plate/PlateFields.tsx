import { createContext, useContext, useEffect, useState, type Dispatch, type SetStateAction } from "react";
import { Plus, Trash2 } from "lucide-react";
import { holeLimit, mm, nextId, plateChecks, roundMm, wall, type Bore, type Plate } from "./drawing";

export const MeasureErrors = createContext<Dispatch<SetStateAction<number>> | undefined>(undefined);

type Setter = (plate: Plate) => void;

export function Measure({ label, value, change, minimum = 0.01 }: {
  label: string; value: number; change: (v: number) => void; minimum?: number;
}) {
  const report = useContext(MeasureErrors);
  const [draft, edit] = useState<string>();
  const invalid = draft !== undefined && (!/^-?(?:\d+\.?\d*|\.\d+)$/.test(draft)
    || Number(draft) < minimum || Number(draft) > 10000 || roundMm(Number(draft)) !== Number(draft));
  useEffect(() => {
    if (!report || !invalid) return;
    report(n => n + 1);
    return () => report(n => n - 1);
  }, [report, invalid]);
  return <input aria-label={label} aria-invalid={invalid} className="input" inputMode="decimal"
    value={draft ?? value} onFocus={e => e.currentTarget.select()} onChange={e => {
      const s = e.target.value;
      edit(s);
      const n = Number(s);
      if (/^-?(?:\d+\.?\d*|\.\d+)$/.test(s) && n >= minimum && n <= 10000 && roundMm(n) === n) change(n);
    }} onKeyDown={ev => {
      if (ev.key === "Enter") ev.currentTarget.blur();
      if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); edit(undefined); }
    }} onBlur={() => { if (!invalid) edit(undefined); }} />;
}

export function PlateSize({ plate, set }: { plate: Plate; set: Setter }) {
  return <div className="plate-fields">
    <label>Width<Measure label="Plate width" value={plate.width} change={width => set({ ...plate, width })}/></label>
    <label>Height<Measure label="Plate height" value={plate.height} change={height => set({ ...plate, height })}/></label>
    <label>Thickness<Measure label="Thickness" value={plate.thickness} change={thickness => set({ ...plate, thickness })}/></label>
    <label>Min wall<Measure label="Minimum wall" minimum={0} value={plate.minWall} change={minWall => set({ ...plate, minWall })}/></label>
  </div>;
}

function rewrite(items: Bore[], p: Bore, values: Partial<Bore>) {
  return items.map(it => it.id === p.id ? { ...p, ...values } : it);
}

export function Positions({ plate, set, selected, select, mating }: {
  plate: Plate; set: Setter; selected: string; select: (id: string) => void; mating: boolean;
}) {
  const { fixture, holes } = plate;
  const points = mating ? fixture?.pins ?? [] : holes;
  const [pinSize, setPinSize] = useState(6);
  const { errors, fits } = plateChecks(plate);
  const remove = () => { const { fixture: _, ...drawing } = plate; set(drawing); };
  function apply(points: Bore[]) {
    if (mating) {
      if (!points.length) remove();
      else set({ ...plate, fixture: { minClearance: fixture?.minClearance ?? .15, pins: points } });
    } else set({ ...plate, holes: points });
  }
  const chosen = points.find(p => p.id === selected);
  const match = chosen && fits.get(chosen.id);
  return <>
    {mating && <div className="plate-pin">
      {!fixture ? <>
        <p>Fit to the bolt centers on a mating part. Copy today’s centers, then move the holes to see what still lines up.</p>
        <label>Bolt diameter <Measure label="Bolt diameter" value={pinSize} change={setPinSize}/></label>
        <button type="button" className="btn" disabled={!holes.length} onClick={() =>
          apply(holes.map((h, i) => ({ ...h, diameter: pinSize, id: "P" + (i + 1) })))}>Copy hole centers</button>
      </> : <>
        <label>Min radial gap <Measure label="Minimum radial gap" minimum={0} value={fixture.minClearance}
          change={minClearance => set({ ...plate, fixture: { ...fixture, minClearance } })}/></label>
        <button type="button" className="btn-link" onClick={remove}>Clear pattern</button>
      </>}
    </div>}
    {points.length > 0 && <div className="plate-table">
      <table aria-label={mating ? "Mating pattern" : "Hole centers"}>
        <thead><tr><th>{mating ? "Pin" : "ID"}</th><th>X</th><th>Y</th><th>Ø</th><th aria-label="Remove" /></tr></thead>
        <tbody>{points.map(p => <tr key={p.id} data-active={selected === p.id}
          data-error={errors.some(e => e.ids.includes(p.id) || e.message.startsWith(p.id + " "))}
          onFocus={() => select(p.id)}>
          <th><button type="button" aria-label={"Select " + p.id} onClick={() => select(p.id)}>{p.id}</button></th>
          {(["x", "y", "diameter"] as const).map(k =>
            <td key={k}><Measure label={p.id + " " + (k === "diameter" ? k : k.toUpperCase())}
              value={p[k]} minimum={k === "diameter" ? .01 : -10000}
              change={v => apply(rewrite(points, p, { [k]: v }))}/></td>)}
          <td><button type="button" title={"Remove " + p.id} aria-label={"Remove " + p.id}
            onClick={() => apply(points.filter(other => other !== p))}><Trash2 size={13}/></button></td>
        </tr>)}</tbody>
      </table>
    </div>}
    {mating ? <>
      <button type="button" className="btn-link" disabled={points.length >= holeLimit}
        onClick={() => apply([...points, { id: nextId(points, "P"), diameter: pinSize, x: roundMm(plate.width / 2), y: roundMm(plate.height / 2) }])}>
        <Plus size={14}/> Add pin
      </button>
      <p>Radial gap = (hole Ø − pin Ø) ÷ 2 − center offset. Nominal geometry only.</p>
    </> : <>
      {chosen && <p><b>{chosen.id}</b> · {mm(wall(chosen, plate), plate.minWall)} to edge
        {match && <> · {mm(match.gap, plate.fixture?.minClearance)} to {match.pin.id}</>}</p>}
      {chosen && <div className="plate-line">
        <span>Mirror</span>
        {(["x", "y"] as const).map(axis => {
          const v = roundMm((axis === "x" ? plate.width : plate.height) - chosen[axis]);
          const disabled = holes.length >= holeLimit || holes.some(h => axis === "x"
            ? h.x === v && h.y === chosen.y : h.x === chosen.x && h.y === v);
          return <button className="btn-link" type="button" key={axis} disabled={disabled} onClick={() => {
            const id = nextId(holes);
            apply([...holes, { ...chosen, [axis]: v, id }]);
            select(id);
          }}>{axis === "x" ? "Left / right" : "Top / bottom"}</button>;
        })}
      </div>}
    </>}
  </>;
}
