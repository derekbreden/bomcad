import { useMemo } from "react";
import { decodeSceneFile, sceneBounds, type Solid } from "../../../../viewer/scene-file.js";
import { alignment, dimension } from "../engineering/ModelSpacing";
import type { LayoutRecord } from "../engineering/layoutRecord";
import type { Approval, BenchOrder } from "./benchApproval";
import { inBrowserSample } from "../../lib/browserSample";

type Point = [number, number];
const mm = (n: number) => Number(n.toFixed(3)) + " mm";

// An orthographic envelope for each solid. Hidden cavities are deliberately outside this view.
function outline(solid: Solid, horizontal: number, vertical: number) {
  const points: Point[] = [];
  for (let i = 0; i < solid.positions.length; i += 3) {
    points.push([solid.positions[i + horizontal], solid.positions[i + vertical]]);
  }
  points.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  function boundary() {
    const chain: Point[] = [];
    for (const p of points) {
      while (chain.length >= 2) {
        const a = chain[chain.length - 2], b = chain[chain.length - 1];
        if ((b[0] - a[0]) * (p[1] - a[1]) > (b[1] - a[1]) * (p[0] - a[0])) break;
        chain.pop();
      }
      chain.push(p);
    }
    return chain.slice(0, -1);
  }
  const lower = boundary();
  points.reverse();
  return lower.concat(boundary());
}

export function projectedLayout(bytes: ArrayBuffer, record: LayoutRecord) {
  const { solids } = decodeSceneFile(bytes);
  const { move, pair } = record;
  const horizontal = move.axis, vertical = horizontal === 2 ? 1 : 2;
  const spans = sceneBounds(solids);
  const width = spans.max[horizontal] - spans.min[horizontal];
  const height = spans.max[vertical] - spans.min[vertical];
  const scale = Math.min(490 / width, 180 / height);
  const x = (n: number) => 335 + (n - spans.min[horizontal] - width / 2) * scale;
  const y = (n: number) => 172 - (n - spans.min[vertical] - height / 2) * scale;
  const fixed = sceneBounds([solids[move.fixed]]), moving = sceneBounds([solids[move.moving]]);
  const a = (fixed.min[horizontal] + fixed.max[horizontal]) / 2;
  const b = (moving.min[horizontal] + moving.max[horizontal]) / 2;
  const wallA = fixed.max[horizontal], wallB = moving.min[horizontal];
  const midWall = (Math.max(fixed.min[vertical], moving.min[vertical]) +
    Math.min(fixed.max[vertical], moving.max[vertical])) / 2;
  const profiles = solids.flatMap((solid, i) => {
    if (pair && solid.name.includes("SP-PCBA-01 ")) return [];
    const selected = i === move.moving || i === move.fixed;
    const points = outline(solid, horizontal, vertical)
      .map(([u, v]) => x(u).toFixed(2) + "," + y(v).toFixed(2)).join(" ");
    return [{ points, selected, i }];
  });
  if (!pair) profiles.sort((a, b) => Number(a.selected) - Number(b.selected));
  return {
    width, height, profiles, pitch: Math.abs(a - b), c1: x(a), c2: x(b),
    faces: { left: x(wallA), right: x(wallB), y: y(midWall), spacing: wallB - wallA },
    left: x(spans.min[horizontal]), right: x(spans.max[horizontal]),
    top: y(spans.max[vertical]), bottom: y(spans.min[vertical]),
    plane: "XYZ"[horizontal] + "–" + "XYZ"[vertical],
  };
}

function Elevation({ drawing, layout }: { drawing: ReturnType<typeof projectedLayout>; layout: LayoutRecord }) {
  const { left, right, top, bottom, c1, c2, pitch, width, height, profiles } = drawing;
  const { faces } = drawing;
  const middle = (faces.left + faces.right) / 2;
  return <svg role="img" aria-label="Measured assembly dimensions" viewBox="0 0 690 318" className="bench-elevation">
    <g stroke="#183640" strokeWidth="1.2" strokeLinejoin="round">
      {profiles.map(({ i, points, selected }) => <polygon key={i} points={points}
        fill={selected ? "#d7efeb" : "#f1f5f6"} stroke={selected ? "#075a54" : "#445a63"} />)}
    </g>
    <g stroke="#415660" fill="none" strokeWidth="1">
      <path d={`M${left} ${bottom + 8}V289 M${right} ${bottom + 8}V289 M${left} 282H${right}
        M${right + 8} ${top}H620 M${right + 8} ${bottom}H620 M613 ${top}V${bottom}`}/>
      {[[left,282], [right,282], [613,top], [613,bottom]].map(([x,y],i) =>
        <path key={i} d={`M${x-4} ${y+4}l8 -8`} strokeWidth="1.7" />)}
      {layout.pair && <>
        <path d={`M${c1} 26V${bottom} M${c2} 26V${bottom}`} strokeDasharray="7 3 1 3"/>
        <path d={`M${c1} 34H${c2} M${c1-4} 38l8 -8 M${c2-4} 38l8 -8`}/>
        <path d={`M${middle} ${faces.y}V${top-5}l10 -10h17`} stroke="#075a54" strokeWidth="1.4"/>
        {faces.spacing > 0 ? <>
          <path d={`M${faces.left-19} ${faces.y}H${faces.right+19}`} stroke="#075a54" strokeWidth="1.4"/>
          <path d={`M${faces.left} ${faces.y}l-8 -3v6Z M${faces.right} ${faces.y}l8 -3v6Z`}
            stroke="none" fill="#075a54"/>
        </> : <circle cx={middle} cy={faces.y} r={2.5} fill="#075a54"/>}
      </>}
    </g>
    <g textAnchor="middle" fill="#102c34" fontSize="16" fontWeight="600">
      <text x={(left+right)/2} y="304">{mm(width)}</text>
      <text x="648" y="177" transform="rotate(-90 648 177)">{mm(height)}</text>
      {layout.pair && <>
        <text x={middle} y="23">{mm(pitch)} centers</text>
        <text x={middle + 32} y={top - 10} textAnchor="start" fill="#075a54" fontSize="15">{dimension(layout.gap)}</text>
      </>}
    </g>
  </svg>;
}

function envelope(bytes: ArrayBuffer) {
  const { min, max } = sceneBounds(decodeSceneFile(bytes).solids);
  return max.map((n, i) => Number((n - min[i]).toFixed(3))).join(" × ") + " mm";
}

export function BenchDrawing({ build, approval, preview, original }: {
  build: BenchOrder; approval: Approval; preview: ArrayBuffer; original: ArrayBuffer;
}) {
  const { order, study, jobId } = build;
  const { layout, by, at, key } = approval;
  const drawing = useMemo(() => projectedLayout(preview, layout), [preview, layout]);
  const sourceSize = useMemo(() => envelope(original), [original]);
  const approvedSize = useMemo(() => envelope(preview), [preview]);
  const reference = order.lines[0].item_id;
  const items = study.components;
  return <article className="bench-sheet">
    <header>
      <div>
        <div className="bench-caption">{inBrowserSample ? "Sample shop copy" : "Shop copy"} · {jobId || order.id}</div>
        <h2>{study.partId} · Revision {study.toRevision}</h2>
        <div>{study.partName}</div>
      </div>
      <div className="bench-stamp">
        <b>{key}</b>
        <span>Approved by {by}</span>
        <span>{new Date(at).toLocaleDateString("en-US", { month: "short", day: "numeric", year: "numeric" })}</span>
      </div>
    </header>
    <dl className="bench-facts">
      <div><dt>Build item</dt><dd>{reference}</dd></div>
      <div><dt>Batch</dt><dd>{study.quantity} {study.unit}</dd></div>
      <div><dt>Plant</dt><dd>{order.plant_id}</dd></div>
      <div><dt>Company</dt><dd>{study.company}</dd></div>
    </dl>
    <div className="bench-view-heading">
      <b>{layout.pair ? "Two cores on one clamp · Sample" : "Projected envelopes"} · {drawing.plane}</b>
      <span>Millimeters · Do not scale</span>
    </div>
    <Elevation drawing={drawing} layout={layout}/>
    <div className="bench-measures">
      <div><b>{dimension(layout.gap)}</b><span>{layout.pair ? "Between housing walls" : layout.moving + " to " + layout.fixed}</span></div>
      <div><b>{layout.pair ? mm(drawing.pitch) + " centers" : "XYZ"[layout.move.axis] + " " + mm(layout.move.distance)}</b>
        <span>{layout.pair ? alignment(layout.move.distance) : "Offset of " + layout.moving}</span></div>
    </div>
    <dl className="bench-comparison">
      <div><dt>Overall dimensions</dt><dd>X × Y × Z</dd></div>
      <div><dt>Original Rev {study.fromRevision || "—"}</dt><dd>{sourceSize}</dd></div>
      <div><dt>Approved Rev {study.toRevision}</dt><dd>{approvedSize}</dd></div>
    </dl>
    <table>
      <thead><tr><th>Component</th>{layout.pair && <th>Per unit</th>}<th>Batch quantity</th></tr></thead>
      <tbody>{items.map((row, i) => {
        const quantity = Number(row.qty_required);
        const each = quantity / study.quantity;
        return <tr key={i}><td>{row.part_id}</td>
          {layout.pair && <td>{Number.isInteger(each) ? each + " " + row.unit : "See batch"}</td>}
          <td>{quantity} {row.unit}</td></tr>;
      })}</tbody>
    </table>
    <footer><span>{order.id} · {key}</span><span>Model {layout.resultDigest.slice(0, 12)}</span></footer>
  </article>;
}
