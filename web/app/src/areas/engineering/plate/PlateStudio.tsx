import { useEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { ArrowRight, Box, Check, Download, FilePlus2, FolderOpen, Plus, Redo2, Undo2 } from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import type { KeptWork } from "../../../kept/work";
import { todayIsoDate } from "../../../lib/format";
import type { BomLineRecord, BomRecord } from "../../../types/domain";
import { effectiveOn } from "../buildPlan";
import { batchSize } from "../quoteStudy";
import { cuttingProblem, holeLimit, matchesBlank, mm, mountPlate, nextId, plateChecks, readPlate, size, title, type Plate, type PlateProposal } from "./drawing";
import { PatternEditor } from "./PatternEditor";
import { PlatePlan } from "./PlatePlan";
import { MeasureErrors, PlateSize, Positions } from "./PlateFields";
import { download, PlateOutput, PlateSolid } from "./PlateFiles";
import { PlateSource, type Vault } from "./PlateSource";

type Link = {
  boms: BomRecord[];
  preferred?: string;
  name: (id: string) => string;
  attach: (proposal: PlateProposal, bom: BomRecord) => void;
};
type Props = {
  initial?: Plate;
  quantity?: number;
  link?: Link;
  vault?: Vault;
  initialMode?: "design" | "files" | "job";
  /** In the tool that keeps it: the plate's kept record and the link its drawing carries. */
  record?: KeptWork<Plate>;
  paperLink?: string;
  /** Actions beside the drawing in the tool that keeps it, such as sharing it. */
  share?: ReactNode;
  workspaceEntry?: ReactNode;
  onChange?: (plate: Plate) => void;
  /** Starts another plate in place of editing this one, as the tool that keeps plates does. */
  onNew?: (plate: Plate) => void;
  onClose?: (plate: Plate) => void;
  onApply?: (plate: Plate) => void;
};

export function plateLine(bom: BomRecord, line: BomLineRecord, date: string) {
  return !line.is_by_product && !line.is_optional && !line.fixed_qty && !line.is_phantom && !Number(line.component_scrap_pct) &&
    effectiveOn(line, date) && Number(line.qty_per) === Number(bom.base_qty) &&
    line.unit.toLowerCase() === "ea" && bom.lines.filter(l => l.component_item_id === line.component_item_id && effectiveOn(l, date)).length === 1;
}

function PlateJob({ plate, quantity, link }: { plate: Plate; quantity: number; link: Link }) {
  const today = todayIsoDate();
  const boms = link.boms.filter(b => effectiveOn(b, today) && b.lines.some(l => plateLine(b, l, today)));
  const [bomId, choose] = useState<string>();
  const [component, select] = useState<string>();
  const matches = boms.flatMap(b => b.lines.filter(l => plateLine(b, l, today) && matchesBlank(plate, link.name(l.component_item_id)))
    .map(line => ({ bom: b, line })));
  const preferred = matches.length === 1 ? matches[0].bom.id : link.preferred;
  const bom = boms.find(b => b.id === (bomId ?? preferred)) ?? boms[0];
  const parts = bom?.lines.filter(l => plateLine(bom, l, today)) ?? [];
  const stock = matches.filter(m => m.bom === bom);
  const suggested = stock.length === 1 ? stock[0].line : undefined;
  const blank = component === undefined ? suggested : parts.find(l => l.component_item_id === component);
  return <div className="plate-work">
    <div className="plate-stage"><PlatePlan plate={plate}/></div>
    <div className="plate-side">
      <strong>{title(plate)} · {quantity} × {plate.material || "Choose a material"}</strong>
      <span>{size(plate)}</span>
      {!bom ? <p>Choose or create a bill of materials with one stock blank per finished unit. Save the design file to use it with your BOM.</p> : <>
        <label>Assembly
          <select className="select" aria-label="Plate assembly" value={bom.id}
            onChange={event => { choose(event.target.value); select(undefined); }}>
            {boms.map(b => <option value={b.id} key={b.id}>
              {link.name(b.parent_item_id)} · {b.parent_item_id} · Rev {b.revision} · {b.plant_id}
            </option>)}
          </select>
        </label>
        <label>Component to machine
          <select className="select" aria-label="Component to machine" value={blank?.component_item_id || ""}
            onChange={event => select(event.target.value)}>
            <option value="">Choose one per assembly</option>
            {parts.map(l => <option value={l.component_item_id} key={l.component_item_id}>
              {link.name(l.component_item_id)} · {l.component_item_id}
            </option>)}
          </select>
        </label>
        <p>{suggested && suggested === blank ? "The stock name matches this material and size. Confirm the actual blank before cutting." :
          "Choose a blank with the same material and dimensions as your drawing."} Add setup and machining costs in the preview.</p>
        {!plate.material && <p role="alert">Enter the plate material before attaching this drawing.</p>}
        <button type="button" className="btn btn-primary" disabled={!blank || !plate.material} onClick={() => {
          if (blank) link.attach({ plate, component: blank.component_item_id, quantity }, bom);
        }}>Preview change <ArrowRight size={14}/></button>
      </>}
    </div>
  </div>;
}

export function PlateStudio({
  initial, quantity, link, vault, initialMode = "design", record, paperLink, share, workspaceEntry, onChange, onNew, onClose, onApply,
}: Props) {
  const inline = !onClose;
  const [saved, setSaved] = useState(() => initial ?? mountPlate(inline));
  const [drag, setDrag] = useState<Plate>();
  const plate = drag ?? saved;
  const [history, setHistory] = useState<{ past: Plate[]; next: Plate[] }>({ past: [], next: [] });
  const [mode, setMode] = useState<"design" | "files" | "job" | "pattern">(initialMode);
  const [showDrawing, setShowDrawing] = useState(false);
  const [solid, setSolid] = useState(false);
  const [selected, select] = useState(saved.holes[0]?.id ?? "");
  const [mating, fit] = useState(false);
  const [adding, add] = useState(false);
  const [snap, setSnap] = useState(1);
  const [batch, setBatch] = useState(String(quantity || 1));
  const [notice, setNotice] = useState("");
  const [invalid, report] = useState(0);
  const group = useRef<EventTarget | null>(null);
  const changed = useRef(onChange);
  changed.current = onChange;
  useEffect(() => changed.current?.(saved), [saved]);
  const qty = batchSize(batch);
  const { edge, web, fit: radial, errors } = plateChecks(plate);
  const problem = cuttingProblem(plate);
  const first = errors[0];
  const set = (value: Plate) => {
    if (JSON.stringify(value) === JSON.stringify(saved)) return;
    const input = document.activeElement?.tagName === "INPUT" ? document.activeElement : null;
    if (!input || input !== group.current) setHistory({ past: [...history.past.slice(-79), saved], next: [] });
    group.current = input;
    setNotice("");
    setSaved(value);
  };
  function open(value: Plate) {
    set(value);
    select(value.holes[0]?.id ?? "");
    fit(false);
    add(false);
    setSolid(false);
    setMode("design");
  }
  function undo(back: boolean) {
    const { past, next } = history;
    const value = (back ? past : next).at(-1);
    if (!value || drag) return;
    group.current = null;
    setHistory(back ? { past: past.slice(0, -1), next: [...next, saved] }
      : { past: [...past, saved], next: next.slice(0, -1) });
    setSaved(value);
    add(false);
    setNotice("");
  }
  const design = mode === "design";
  const picked = plate.holes.find(h => h.id === selected);
  const canOutput = !invalid && !problem && !drag && !adding;
  const canAttach = canOutput && !!qty && !!plate.material;
  const save = () => {
    try { download(plate, "design", record); setNotice("Design file downloaded"); }
    catch (err) { setNotice(err instanceof Error ? err.message : "Check the drawing."); }
  };
  const exports = <>
    <button type="button" className={inline ? "btn btn-primary" : "btn"} disabled={!canOutput}
      title="2D cut profile in mm" onClick={() => download(plate, "dxf")}>{inline ? "Download DXF" : "DXF"}</button>
    <button type="button" className="btn" disabled={!canOutput}
      title="3D solid in mm" onClick={() => download(plate, "step")}>{inline ? "Download STEP" : "STEP"}</button>
  </>;
  const footer = <div className="plate-tools">
    {inline && exports}
    <button type="button" className="btn" disabled={!!invalid} onClick={save}>
      <Download size={14}/> {inline ? "Save editable design" : "Save design"}
    </button>
    <button type="button" className="btn" disabled={!canOutput || !qty} onClick={() => setShowDrawing(true)}>Shop drawing</button>
    {share}
    <span className="plate-push" role="status">{notice}</span>
    {!onApply && <label>Quantity <input className="input" inputMode="numeric" aria-label="Plate quantity"
      value={batch} onChange={e => setBatch(e.target.value)} aria-invalid={!qty}/></label>}
    {link && <button className="btn btn-primary" type="button" disabled={!canOutput || !qty} onClick={() => setMode("job")}>
      Use with BOM <ArrowRight size={14}/></button>}
    {onApply && <button type="button" className="btn btn-primary" disabled={!canAttach} onClick={() => onApply(readPlate(plate))}>Use this drawing</button>}
  </div>;

  const details = <>
    <div className="plate-fields plate-name">
      <label>Drawing<input className="input" maxLength={60} value={plate.name} onChange={e => set({ ...saved, name: e.target.value })}/></label>
      <label>Rev<input className="input" maxLength={16} value={plate.revision} onChange={e => set({ ...saved, revision: e.target.value })}/></label>
      <label>Material<input className="input" maxLength={60} value={plate.material} onChange={e => set({ ...saved, material: e.target.value })}/></label>
    </div>
    <PlateSize plate={plate} set={set}/>
  </>;
  const content =
    <MeasureErrors.Provider value={report}>
    <div className="plate-studio">
      {!!invalid && <p role="alert">Check the highlighted measurements. Use up to six decimal places. Escape cancels an entry.</p>}
      {mode === "pattern" ? <PatternEditor invalid={!!invalid} plate={saved} cancel={() => setMode("design")}
        apply={(value, first) => {
          open(value);
          if (first) select(first);
        }}/> : mode === "files" ? <PlateSource invalid={!!invalid} plate={saved} record={record} vault={vault} close={() => setMode("design")} accept={open}/> :
        mode === "job" && link && qty ? <>
          <div className="plate-line">
            <button type="button" className="btn-link" onClick={() => setMode("design")}>← Back to plate</button>
            <button type="button" className="btn" disabled={!!invalid} onClick={save}>Save design</button>{notice}
          </div>
          <PlateJob plate={plate} quantity={qty} link={link}/>
        </> : <>
        <div className="plate-line">
          <button type="button" className="btn" disabled={!!invalid} onClick={() => setMode("files")}><FolderOpen size={14}/> Open drawing</button>
          <button type="button" className="btn" onClick={() => (onNew ?? open)(mountPlate(true))}><FilePlus2 size={14}/> {inline ? "New plate" : "New"}</button>
          {inline && <button type="button" className="btn-link" onClick={() => (onNew ?? open)(mountPlate())}>Try a motor mount</button>}
          <span className="plate-history">
            <button type="button" className="btn-link" disabled={!history.past.length || !!drag} title="Undo"
              aria-label="Undo plate edit" onClick={() => undo(true)}><Undo2 size={16}/></button>
            <button type="button" className="btn-link" disabled={!history.next.length || !!drag} title="Redo"
              aria-label="Redo plate edit" onClick={() => undo(false)}><Redo2 size={16}/></button>
          </span>
          <span className="plate-push" />
          <button type="button" className="btn" aria-pressed={solid && !problem} disabled={!!problem || !!invalid}
            onClick={() => { setSolid(!solid); add(false); }}><Box size={15}/>{solid && !problem ? "Plan" : "3D solid"}</button>
          {!inline && exports}
        </div>
        <div className={inline ? "plate-work plate-work-inline" : "plate-work"}>
          {inline && <div className="plate-details">{details}</div>}
          <div className="plate-left">
            <div className="plate-stage">
              {solid && !problem ? <PlateSolid plate={plate}/> :
                <PlatePlan plate={plate} selected={selected} snap={snap} onSelect={h => { select(h.id); fit(false); }}
                  onMove={(id, point, finished) => {
                    const proposal = { ...saved, holes: saved.holes.map(h => h.id === id ? { ...h, ...point } : h) };
                    if (finished) { setDrag(undefined); set(proposal); }
                    else setDrag(proposal);
                  }}
                  onPlace={adding ? point => {
                    const id = nextId(saved.holes);
                    set({ ...saved, holes: [...saved.holes, { id, ...point, diameter: picked?.diameter ?? 6.6 }] });
                    select(id);
                    add(false);
                    fit(false);
                  } : undefined} />}
            </div>
            <div className="plate-line">
              <button type="button" className="btn" aria-pressed={adding} disabled={plate.holes.length >= holeLimit}
                onClick={() => { setSolid(false); add(!adding); }}>
                <Plus size={14}/> {adding ? "Cancel hole" : "Add hole"}
              </button>
              <button type="button" className="btn" disabled={!!invalid} onClick={() => setMode("pattern")}>Bolt pattern</button>
              <label>Snap<select className="select" aria-label="Grid snap" value={snap} onChange={e => setSnap(Number(e.target.value))}>
                {[.1, .5, 1, 5].map(v => <option key={v} value={v}>{mm(v)}</option>)}
              </select></label>
              <span className="plate-push"/>
              <span>{adding ? "Choose the new center on the plate" : solid && !problem ? "Drag to orbit" :
                plate.holes.length > 0 && "Drag a hole or type its center"}</span>
            </div>
            <div className="plate-marks">
              <span>Min edge <b>{Number.isFinite(edge) ? mm(edge, plate.minWall) : "—"}</b></span>
              <span>Between holes <b>{Number.isFinite(web) ? mm(web, plate.minWall) : "—"}</b></span>
              <span>Radial gap <b>{Number.isFinite(radial) ? mm(radial, plate.fixture?.minClearance) : plate.fixture ? "No match" : "No pins"}</b></span>
            </div>
            <div className="plate-line" aria-live="polite">
              {problem ? <span role={plate.holes.length || !inline ? "alert" : undefined}>{problem} {errors.length > 1 && " +" + (errors.length - 1) + " more"}</span> :
                <span className="plate-ok"><Check size={15}/> {plate.fixture ? "Walls and pin clearances meet the drawing" : "Walls meet the drawing"}</span>}
              {first?.ids[0] && <button className="btn-link" type="button" onClick={() => { select(first.ids[0]); fit(false); }}>Select {first.ids[0]}</button>}
              {!qty && <span role="alert">Enter a whole quantity from 1 to 100,000.</span>}
              {onApply && !plate.material && <span role="alert">Enter the material for this drawing.</span>}
            </div>
          </div>
          <div className="plate-side">
            {!inline && details}
            <div className="plate-tabs" role="group" aria-label="Drawing features">
              <button type="button" aria-pressed={!mating} onClick={() => fit(false)}>Holes · {plate.holes.length}</button>
              <button type="button" aria-pressed={mating} onClick={() => fit(true)}>Mating pins · {plate.fixture?.pins.length ?? 0}</button>
            </div>
            <Positions plate={plate} selected={selected} set={set} select={select} mating={mating}/>
          </div>
        </div>
      </>}
      {showDrawing && qty && <PlateOutput plate={plate} job={{ qty }} record={record} link={paperLink} close={() => setShowDrawing(false)}/>}
    </div>
    </MeasureErrors.Provider>;

  if (!onClose) return <div className="plate-page">
    {content}
    {design && footer}
    {design && canOutput && plate.material && workspaceEntry}
  </div>;
  return createPortal(<DrawerModal open onClose={() => onClose(saved)} variant="modal" width="wide"
    title={mode === "job" ? "Choose a stock blank" : "Mounting plate"}
    subtitle={mode === "job" ? undefined : "Millimetres · Origin at bottom left"}
    footer={design ? footer : undefined}>
    {content}
  </DrawerModal>, document.body);
}
