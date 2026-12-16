import { useRef, type PointerEvent, type KeyboardEvent } from "react";
import { plateChecks, roundMm, type Plate, type Bore } from "./drawing";

type Point = Pick<Bore, "x" | "y">;
type Props = {
  plate: Plate;
  selected?: string;
  reference?: Plate;
  pattern?: { ids: string[]; pins: string[]; x: number; y: number; pitch?: number; outline?: { width: number; height: number; angle: number } };
  sheet?: boolean;
  onSelect?: (hole: Bore) => void;
  onMove?: (id: string, point: Point, finished: boolean) => void;
  onPlace?: (point: Point) => void;
  snap?: number;
};

function Dim({ x, y, length, value, vertical, accent }: {
  x: number; y: number; length: number; value: number; vertical?: boolean; accent?: boolean;
}) {
  const label = String(value);
  const enough = length >= label.length * 9 + 15;
  return <g transform={"translate(" + x + " " + y + ")" + (vertical ? " rotate(-90)" : "")}
    fill={accent ? "#05695d" : "#254e6d"} stroke={accent ? "#137c70" : "#426782"} pointerEvents="none">
    <path d={"M0 -6v12 M" + length + " -6v12 M0 0H" + length} strokeWidth="1.2" />
    {[0, length].map((offset, i) => <path key={i} transform={"translate(" + offset + " 0)"}
      d="M-4 4L4 -4" strokeWidth="1.6" />)}
    <text stroke="none" fontSize="15" fontWeight={600} textAnchor={enough ? "middle" : "start"}
      x={enough ? length / 2 : length + 7} y={-7}>{label}</text>
  </g>;
}

export function PlatePlan({ plate, selected, onSelect, onMove, onPlace, snap = 1, reference, sheet, pattern }: Props) {
  const root = useRef<SVGSVGElement>(null);
  const drag = useRef<{ id: string; offset: Point; start: Point; pointer: number; moved: boolean } | undefined>(undefined);
  const w = Math.max(plate.width, .01), h = Math.max(plate.height, .01);
  const scale = Math.min(502 / w, 315 / h);
  const l = 317 - w * scale / 2, r = l + w * scale;
  const b = 212 + h * scale / 2, t = b - h * scale;
  const X = (u: number) => l + u * scale;
  const Y = (v: number) => b - v * scale;
  const { errors } = plateChecks(plate);
  const selectedHole = plate.holes.find(h => h.id === selected);
  const invalid = (id: string) => errors.some(e => e.ids.includes(id));
  const invalidPin = (id: string) => errors.some(e => e.message.startsWith(id + " "));
  const inside = (p: Point) => p.x >= 0 && p.x <= w && p.y >= 0 && p.y <= h;
  const point = (ev: PointerEvent) => {
    const local = new DOMPoint(ev.clientX, ev.clientY).matrixTransform(root.current!.getScreenCTM()!.inverse());
    return { x: (local.x - l) / scale, y: (b - local.y) / scale };
  };
  const grid = (v: number) => roundMm(Math.round(v / snap) * snap);
  function start(ev: PointerEvent, hole: Bore) {
    if (!onMove || ev.button !== 0 || onPlace || drag.current) return;
    ev.stopPropagation();
    const { x, y } = point(ev);
    drag.current = { id: hole.id, offset: { x: x - hole.x, y: y - hole.y }, start: { x: hole.x, y: hole.y },
      pointer: ev.pointerId, moved: false };
    root.current!.setPointerCapture(ev.pointerId);
    onSelect?.(hole);
  }
  function shift(ev: PointerEvent, finished: boolean) {
    const moving = drag.current;
    if (!moving || moving.pointer !== ev.pointerId) return;
    if (finished) drag.current = undefined;
    const p = point(ev);
    const { x, y } = moving.offset;
    const next = { x: grid(p.x - x), y: grid(p.y - y) };
    if (!moving.moved && (finished || Math.hypot(p.x - x - moving.start.x, p.y - y - moving.start.y) * scale < 2)) return;
    moving.moved = true;
    onMove?.(moving.id, { x: Math.max(0, Math.min(w, next.x)), y: Math.max(0, Math.min(h, next.y)) }, finished);
  }
  function keys(ev: KeyboardEvent, hole: Bore) {
    if (!onMove) return;
    if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); onSelect?.(hole); return; }
    const d = ev.shiftKey ? 1 : 0.1;
    const dx = ev.key === "ArrowLeft" ? -d : ev.key === "ArrowRight" ? d : 0;
    const dy = ev.key === "ArrowUp" ? d : ev.key === "ArrowDown" ? -d : 0;
    if (dx || dy) {
      ev.preventDefault();
      onSelect?.(hole);
      onMove(hole.id, { x: roundMm(hole.x + dx), y: roundMm(hole.y + dy) }, true);
    }
  }
  return <svg ref={root} viewBox="0 0 640 424" className="plate-plan" role={onMove ? "group" : "img"}
    aria-label="Plate dimensions in millimetres" style={{ cursor: onPlace ? "crosshair" : undefined }}
    onPointerDown={ev => {
      if (ev.button !== 0 || !onPlace) return;
      const p = point(ev);
      if (inside(p)) onPlace({ x: grid(p.x), y: grid(p.y) });
    }}
    onPointerMove={ev => shift(ev, false)} onPointerUp={ev => shift(ev, true)}
    onPointerCancel={() => {
      const moving = drag.current;
      drag.current = undefined;
      if (moving?.moved) onMove?.(moving.id, moving.start, true);
    }}>
    <path d={"M" + l + " " + t + "H" + r + "V" + b + "H" + l + "Z"} fill={sheet ? "#fff" : "#e5eff5"} stroke="#244c69" strokeWidth="2" />
    {!sheet && plate.minWall * 2 < Math.min(w, h) && <rect x={X(plate.minWall)} y={Y(h - plate.minWall)}
      width={(w - 2 * plate.minWall) * scale} height={(h - 2 * plate.minWall) * scale}
      stroke="#71a199" strokeWidth="1" strokeDasharray="5 5" fill="none" />}
    <g fill="none" stroke="#668197" strokeWidth=".8">
      <path d={"M" + l + " " + (t - 3) + "v-24M" + r + " " + (t - 3) + "v-24M" + (l - 3) + " " + t + "h-24M" + (l - 3) + " " + b + "h-24"} />
      {!sheet && selectedHole && inside(selectedHole) && <path stroke="#177e73" strokeDasharray="4 5"
        d={"M" + X(selectedHole.x) + " " + (b + 24) + "V" + Y(selectedHole.y) + "H" + (r + 20)} />}
    </g>
    <Dim x={l} y={t - 19} length={w * scale} value={plate.width} />
    <Dim vertical x={l - 17} y={b} length={h * scale} value={plate.height} />
    {selectedHole && inside(selectedHole) && !sheet && <>
      <Dim x={l} y={b + 24} length={selectedHole.x * scale} value={selectedHole.x} accent />
      <Dim vertical x={r + 31} y={b} length={selectedHole.y * scale} value={selectedHole.y} accent />
    </>}
    <g stroke="#264767" fill="#264767" pointerEvents="none">
      <path d={"M" + l + " " + b + "v-10h10z"} />
      <text x={l - 9} y={b + 20} textAnchor="end" fontSize="13" stroke="none">0,0</text>
      <text x={l} y={405} fontSize="13" stroke="none" visibility={selectedHole && !sheet ? "hidden" : "visible"}>X →  ·  Y ↑</text>
      <text x={r} y={405} textAnchor="end" fontSize="13" stroke="none">{plate.thickness} mm thick</text>
    </g>
    {pattern && <g stroke="#9a6c17" strokeDasharray="5 4" fill="none" strokeWidth="1.2" transform={"translate(" + X(pattern.x) + " " + Y(pattern.y) + ")"}>
      {pattern.pitch && <circle r={pattern.pitch * scale / 2}/>}
      {pattern.outline && <rect x={-pattern.outline.width * scale / 2} y={-pattern.outline.height * scale / 2}
        width={pattern.outline.width * scale} height={pattern.outline.height * scale}
        transform={"rotate(" + -pattern.outline.angle + ")"}/>}
      <path d="M-12 0H12M0 -12V12"/>
    </g>}
    {reference?.holes.map(h => <circle key={h.id} cx={X(h.x)} cy={Y(h.y)} r={h.diameter * scale / 2}
      stroke="#a15d00" strokeWidth="2.5" strokeDasharray="4 3" fill="none" pointerEvents="none" />)}
    {plate.holes.map(hole => {
      const x = X(hole.x), y = Y(hole.y), radius = Math.min(660, hole.diameter * scale / 2);
      const active = selected === hole.id || pattern?.ids.includes(hole.id);
      const color = invalid(hole.id) ? "#ba3528" : active ? "#026f61" : "#234a68";
      const above = y - t > radius + 19;
      return <g key={hole.id} transform={"translate(" + x + " " + y + ")"}
        style={{ cursor: onMove && !onPlace ? "grab" : undefined, touchAction: onMove ? "none" : undefined }}
        onPointerDown={ev => start(ev, hole)} onKeyDown={ev => keys(ev, hole)}
        role={onMove ? "button" : undefined} tabIndex={onMove ? 0 : undefined}
        aria-label={onMove ? "Move " + hole.id + " · X " + hole.x + " Y " + hole.y + " diameter " + hole.diameter : undefined}>
        <circle r={radius} stroke={color} strokeWidth={active ? 3 : 1.8} fill={active ? "#ccf2e9" : "#fff"} />
        <path stroke={color} strokeWidth="1" d={"M-6 0H6M0 -6V6"} />
        {radius < 12 && <circle r="12" fill="transparent" />}
        <text y={above ? -radius - 7 : radius + 16} textAnchor="middle" fill={color} fontSize="13.5"
          fontWeight="600" pointerEvents="none">{hole.id}</text>
      </g>;
    })}
    {!sheet && plate.fixture?.pins.map(pin => <circle key={pin.id} cx={X(pin.x)} cy={Y(pin.y)}
      r={pin.diameter * scale / 2} fill={pattern?.pins.includes(pin.id) ? "#e6aa3250" : "#d08a141f"} stroke={invalidPin(pin.id) ? "#ba3528" : "#ab7210"} strokeWidth="1.5"
      strokeDasharray="4 2" pointerEvents="none" />)}
  </svg>;
}
