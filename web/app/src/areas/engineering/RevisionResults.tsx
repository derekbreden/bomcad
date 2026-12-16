import { useEffect, useMemo, useRef, useState } from "react";
import { Download, Focus, RotateCcw } from "lucide-react";
import { BomcadViewer3D } from "../../components/BomcadViewer3D";
import { triggerBlobDownload } from "../../lib/format";
import type { ThemeMode } from "../../types/domain";
import type { Bounds, ModelInfo, Pair } from "./geometryEngine";
import { fileLabel, type RevisionFile } from "./revisionFiles";
import { failedBodies, selectedFit, type Correction } from "./fitComparison";
import { RecordFitReview, RequestFitReview } from "./FitReviewAction";
import { layerBody, revisionLayers, type LayerMode } from "./revisionLayers";
import {
  autoPairs, checkText, gapText, length, neighbors, pairSolid, vector, volume,
  type Body, type Fit, type Review, type RevisionChange,
} from "./revisionAnalysis";

interface Props {
  review: Review;
  correction?: Correction;
  onClose: () => void;
  left: RevisionFile;
  right: RevisionFile;
  theme: ThemeMode;
  onMatch: (pairs: Pair[]) => void;
  onMeasure: (part: string, neighbor: string) => void;
  checks: Fit[];
  measuringError: string;
}

const action: Record<RevisionChange, string> = {
  moved: "Moved", changed: "Surface change", same: "Same mesh", removed: "Earlier only",
  added: "Later only", remeshed: "Within mesh tolerance",
};
const modes: LayerMode[] = ["Earlier", "Overlay", "Later"];

function center([lo, hi]: Bounds) {
  return hi.map((n, i) => (n + lo[i]) / 2);
}

function extent([lo, hi]: Bounds) {
  return hi.map((n, i) => Number((n - lo[i]).toFixed(3))).join(" × ") + " mm";
}

function dimensions({ solids }: ModelInfo) {
  return solids.map(({ name, bounds }, i) => {
    const xyz = center(bounds).map(n => Number(n.toFixed(3))).join(", ");
    return "#" + (i + 1) + " · " + (name.trim() || "Unnamed") + " · " + extent(bounds) + " · (" + xyz + ")";
  });
}

function matching(review: Review) {
  const { earlier, later, pairs } = review;
  const automatic = new Map(autoPairs(earlier, later));
  const unmatched = earlier.solids.length + later.solids.length - 2 * pairs.length;
  if (unmatched) return unmatched + " unpaired · Match solids";
  if (earlier.solids.length === 1) return "One body per file";
  if (automatic.size === pairs.length && pairs.every(([a, b]) => automatic.get(a) === b)) {
    return pairs.length + " paired by name";
  }
  return pairs.length + " paired · Review matches";
}

function PairEditor({ review, onMatch, onClose }: Pick<Props, "review" | "onMatch"> & { onClose: () => void }) {
  const { earlier, later } = review;
  const [pairs, setPairs] = useState(review.pairs);
  const before = useMemo(() => dimensions(earlier), [earlier]);
  const after = useMemo(() => dimensions(later), [later]);
  const selected = new Map(pairs);
  const taken = new Set(selected.values());
  return <section className="revision-match">
    <p>Match by size and center (X, Y, Z in mm). Leave new, removed or uncertain parts unpaired.</p>
    <div className="revision-match-list">
      {before.map((name, i) => <label key={i}>
        <span>{name}</span>
        <select className="select" value={selected.get(i) ?? -1} aria-label={"Later match for " + name}
          onChange={event => setPairs(pairSolid(pairs, i, Number(event.target.value)))}>
          <option value={-1}>Unpaired</option>
          {after.map((candidate, j) =>
            <option key={j} value={j} disabled={taken.has(j) && selected.get(i) !== j}>{candidate}</option>)}
        </select>
      </label>)}
    </div>
    <div className="revision-line">
      <button className="btn-link" onClick={() => setPairs(autoPairs(earlier, later))}>Reset matches</button>
      <button className="btn" onClick={onClose}>Cancel</button>
      <button className="btn btn-primary" onClick={() => onMatch(pairs)}>Compare these pairs</button>
    </div>
  </section>;
}

function changeText(body: Body) {
  const amount = body.moved_mm;
  if ((body.change === "moved" || body.change === "changed") && amount != null)
    return action[body.change] + (body.change === "changed" ? " ≈ " : " ") + length(amount);
  return action[body.change];
}

function material(body: Body) {
  if (body.change !== "changed") return "";
  if (body.large) return "Volume not measured at this mesh size.";
  if (!body.closed) return "Open surface · Volume unavailable.";
  const amounts = [];
  if (body.added_mm3) amounts.push(volume(body.added_mm3) + " added");
  if (body.removed_mm3) amounts.push(volume(body.removed_mm3) + " removed");
  if (!amounts.length) return "No reliable volume difference.";
  if ((body.precision_mm3 ?? 0) > .1) amounts.push("Mesh uncertainty ≈ " + volume(body.precision_mm3!));
  return amounts.join(" · ");
}

function describe(body: Body, review: Review) {
  if (body.change === "moved" && body.moved_by) return vector(body.moved_by);
  if (body.change === "remeshed") return "Different triangles. No change resolved beyond the facet estimate.";
  if (body.change === "same") return "The vertices and triangles coincide.";
  if (body.a == null || body.b == null) {
    const bounds = body.a != null ? review.earlier.solids[body.a].bounds : review.later.solids[body.b!].bounds;
    return extent(bounds) + ". Check for a renamed or repeated part.";
  }
  return extent(review.earlier.solids[body.a].bounds) + " → " + extent(review.later.solids[body.b].bounds);
}

function evidence(review: Review, left: RevisionFile, right: RevisionFile, checks: Fit[], warning: string) {
  const file = (model: ModelInfo, source: RevisionFile) => [
    fileLabel(source), source.unit ? "File units " + source.unit : "Model in mm", extent(model.bounds),
    "Mesh digest " + model.digest,
  ].join(" · ");
  const lines = [
    "Bomcad · Revision comparison",
    "Earlier · " + file(review.earlier, left),
    "Later · " + file(review.later, right),
    "World coordinates · mm · +Z up · Original origins preserved",
    "Surface differences are sampled from the meshes, allowing for facet error and " + length(review.floor) + ".",
    "",
    ...(warning ? [warning, ""] : []),
    ...review.bodies.map(body => [
      body.label, changeText(body), describe(body, review), material(body),
      "Earlier #" + (body.a == null ? "—" : body.a + 1) + " → Later #" + (body.b == null ? "—" : body.b + 1),
    ].filter(Boolean).join(" · ")),
  ];
  const name = (key: string) => review.bodies.find(b => b.name === key)?.label;
  for (const check of checks) {
    lines.push("", "Fit · " + name(check.part) + " / " + name(check.neighbor),
      gapText(check.earlier) + " → " + gapText(check.later), checkText(check));
  }
  triggerBlobDownload(new Blob([lines.join("\n") + "\n"], { type: "text/plain;charset=utf-8" }), "revision-comparison.txt");
}

function scaleWarning({ earlier, later }: Review) {
  const span = ({ bounds: [lo, hi] }: ModelInfo) => Math.max(...hi.map((value, i) => value - lo[i]));
  const ratio = span(later) / span(earlier);
  const difference = Math.max(ratio, 1 / ratio);
  if (difference >= 10) return "The longest sides differ by about " + difference.toPrecision(3) + "×. Check export units.";
  return "";
}

export function RevisionResults({ review, left, right, theme, onMatch, onMeasure, checks, measuringError,
  correction, onClose }: Props) {
  const { earlier, later, bodies } = review;
  const failed = failedBodies(review, correction);
  const sidebar = useRef<HTMLElement>(null);
  const [pairing, setPairing] = useState(false);
  const [part, setPart] = useState(failed?.part ?? bodies[0]);
  const [mode, setMode] = useState<LayerMode>("Overlay");
  const [isolate, setIsolate] = useState(false);
  const [picked, setPicked] = useState(failed?.neighbor.name);
  const [viewError, setViewError] = useState("");
  const candidates = useMemo(() => neighbors(review, part), [review, part]);
  const neighbor = candidates.find(body => body.name === picked) ?? candidates[0];
  const [scanning, setScanning] = useState(false);
  const readings = useMemo(() => new Map(checks.filter(fit => fit.part === part.name).map(fit => [fit.neighbor, fit])), [part, checks]);
  const check = neighbor && readings.get(neighbor.name);
  const measured = useMemo(() => check && selectedFit(review, left, right, check), [review, left, right, check]);
  const offTarget = failed && (failed.part !== part || failed.neighbor.name !== neighbor?.name);
  const contacts = candidates.filter(body => body.possibleContact);
  const unmeasured = contacts.filter(body => !readings.has(body.name));
  const next = !check ? neighbor : scanning ? unmeasured[0] : undefined;
  useEffect(() => {
    if (!pairing && next) onMeasure(part.name, next.name);
  }, [part, next, pairing, onMeasure]);
  const focus = useMemo(() => isolate ? [part.name, ...(neighbor ? [neighbor.name] : [])] : [], [isolate, part, neighbor]);
  const framing = useMemo(() => review.layers.filter(name => focus.includes(layerBody(name))), [review, focus]);
  const points = useMemo(() => {
    if (mode === "Overlay") {
      if (part.change === "moved" && part.a != null && part.b != null) {
        return [center(earlier.solids[part.a].bounds), center(later.solids[part.b].bounds)];
      }
      return;
    }
    const gap = mode === "Earlier" ? check?.earlier : check?.later;
    if (gap?.point_a && gap?.point_b) return [gap.point_a, gap.point_b];
  }, [part, mode, earlier, later, check]);
  const layers = useMemo(() => revisionLayers(review, mode, focus), [review, mode, focus]);
  const changed = bodies.filter(body => body.change !== "same" && body.change !== "remeshed");
  const moved = changed.filter(body => body.change === "moved");
  const oneShift = moved.length === bodies.length && moved.length > 1 && moved.every(body =>
    body.moved_by?.every((value, i) => Math.abs(value - moved[0].moved_by![i]) <= review.floor));
  const warning = scaleWarning(review) || (oneShift ? "Every body shares this shift. Check the export origin." : "");
  const unpaired = earlier.solids.length + later.solids.length !== review.pairs.length * 2;
  function inspect(body: Body) {
    setPart(body);
    setPicked(undefined);
    setScanning(false);
    if ((mode === "Earlier" && body.a == null) || (mode === "Later" && body.b == null)) setMode("Overlay");
  }
  return <>
    <div className="revision-line">
      {changed.length && !pairing ? <button className="btn-link revision-count" type="button"
        onClick={() => sidebar.current?.scrollIntoView({ block: "start" })}>{changed.length} to review ↓</button> : null}
      <strong>{changed.length ? changed.length + " to review" : "No change resolved"}</strong>
      <button type="button" className="btn-link" aria-expanded={pairing} onClick={() => setPairing(!pairing)}>
        {matching(review)}
      </button>
      <button type="button" className="btn-link" disabled={pairing || !!(next && !measuringError)}
        onClick={() => evidence(review, left, right, checks, warning)}>
        <Download size={13} /> Save report
      </button>
    </div>
    {warning && <p role="alert">{warning}</p>}
    {pairing ? <PairEditor review={review} onMatch={onMatch} onClose={() => setPairing(false)} /> :
    <div className="revision-grid">
      <section className="revision-viewport">
        <div className="revision-line">
          <div role="group" aria-label="Model view">
            {modes.map(value => <button type="button" className="btn" key={value}
              aria-pressed={mode === value} onClick={() => setMode(value)}>{value}</button>)}
          </div>
          {bodies.length > 1 && <button type="button" className="btn" onClick={() => setIsolate(!isolate)}
            aria-pressed={isolate}>{isolate ? <RotateCcw size={14} /> : <Focus size={14} />}
            {isolate ? "Whole model" : neighbor ? "Isolate pair" : "Isolate"}</button>}
        </div>
        <div className="revision-stage">
          <BomcadViewer3D bytes={review.preview} fileName="revisions.mesh" className="local-preview"
            theme={theme} height="clamp(270px, 46dvh, 560px)" layers={layers} measuredPoints={points} frameParts={framing}
            onError={setViewError} onSelectSolid={({ solid }) => {
              const selected = solid ? bodies.find(body => body.name === layerBody(solid)) : undefined;
              if (selected) inspect(selected);
            }} />
          {!layers.length && <p role="status">No matching solid in this file.</p>}
          {viewError && <p role="alert">{viewError}</p>}
        </div>
        <div className="revision-key">
          <span>Earlier</span><span>Later</span><span>Shared</span>
          <small>{points ? mode === "Overlay" ? "Center shift" : "Closest points" : "X Y Z in mm"}</small>
        </div>
      </section>
      <section className="revision-sidebar" ref={sidebar}>
        <div className="revision-list" aria-label="Solids">
          {bodies.map(body => <button key={body.name} type="button" aria-pressed={part === body}
            onClick={() => inspect(body)}>
            <strong>{body.label}</strong><span>{changeText(body)}</span>
          </button>)}
        </div>
        <div className="revision-detail">
          <strong>{part.label}</strong>
          <p>{describe(part, review)}</p>
          {material(part) && <p>{material(part)}</p>}
        </div>
        {neighbor && <div className="revision-fit">
          <label>Check against
            <select className="select" value={neighbor.name} onChange={e => setPicked(e.target.value)}>
              {candidates.map(body => <option key={body.name} value={body.name}>{body.label}</option>)}
            </select>
          </label>
          <div aria-live="polite">
            {measuringError && !check ? <p role="alert">{measuringError}</p> :
              !check ? <p>Measuring surfaces…</p> : <>
                <dl><dt>Earlier</dt><dd>{gapText(check.earlier)}</dd>
                  <dt>Later</dt><dd data-overlap={!!check.later?.intersection_volume_mm3}>{gapText(check.later)}</dd>
                </dl>
                <p>{checkText(check)}</p>
              </>}
          </div>
        </div>}
        {correction ? !failed ? <p role="alert">The earlier model does not match this ticket.
          Choose {correction.review.later.file} as Earlier.</p> :
          (check || offTarget || !neighbor) && <RecordFitReview key={part.name + neighbor?.name} task={correction} measured={measured}
            reset={offTarget ? () => { inspect(failed.part); setPicked(failed.neighbor.name); setMode("Overlay"); } : undefined} /> :
          check && <RequestFitReview key={part.name + neighbor?.name} measured={measured} onClose={onClose} />}
        {contacts.length > 1 && <div className="revision-contacts">
          <button type="button" className="btn-link" aria-expanded={scanning} onClick={() => setScanning(!scanning)}>
            {scanning ? unmeasured.length ? "Stop checking" : "Hide checks" : "Check possible contacts (" + contacts.length + ")"}
          </button>
          {scanning && <>
            <small role="status">{contacts.length - unmeasured.length} of {contacts.length} checked · {part.label}</small>
            {measuringError && check && <p role="alert">{measuringError}</p>}
            <div className="revision-list">
              {contacts.map(candidate => {
                const result = readings.get(candidate.name);
                return <button type="button" key={candidate.name} aria-pressed={candidate === neighbor}
                  onClick={() => { setPicked(candidate.name); setIsolate(true); setMode("Overlay"); }}>
                  <strong>{candidate.label}</strong>
                  <span data-overlap={!!result?.later?.intersection_volume_mm3}>
                    {result ? gapText(result.earlier) + " → " + gapText(result.later) : "Waiting"}
                  </span>
                </button>;
              })}
            </div>
          </>}
        </div>}
      </section>
    </div>}
    <details className="revision-basis">
      <summary>Dimensions and measurement limits</summary>
      <p>Earlier · {extent(earlier.bounds)}<br />Later · {extent(later.bounds)}</p>
      <p>Each translation follows corresponding vertices. Other surface changes are the largest sampled
        differences beyond the mesh’s estimated facet error and {length(review.floor)}. Gaps and overlaps
        use the exported surfaces. The contact check measures parts whose bounding boxes touch or
        overlap in either model. Check fine tolerances in the source drawing.</p>
      {unpaired && <p>Names can change on export. An unpaired body may be a renamed part.</p>}
    </details>
  </>;
}
