// The pick grammar, version 1: text a person copies out of the viewer and an agent reads as
// exact geometry, and the reverse. One line per pick; coordinates are millimetres, +Z up, with
// three decimals. A line may start with its own label and may close on quoted words.
//
//   file: <path>
//   solid: <name>
//   edge: x=… y=… z=… → x=… y=… z=… · len … · straight · dir x=… y=… z=…
//   edge: x=… → x=… · len … · arc r=… · center x=… · axis x=…
//   edge: x=… → x=… · len … · curve
//   edge: circle ⌀… · center x=… · circumference … · axis x=…
//   face: plane · n x=… · thru x=…
//   face: cylinder · r=… · axis x=… · dir x=…
//   face: curved · near x=…
//   face: x=… y=… z=…                 the face that point lies on
//   sources: <record>; <record>       what made the face above
//   click: x=… y=… z=…
//   box: x=… y=… z=… to x=… y=… z=…
//   view: az=… el=…                   degrees: azimuth from +X toward +Y, elevation up from level
//
// Points in a request are [x, y, z] arrays. Nothing here depends on the browser or three.js.

export const GRAMMAR_VERSION = 1;

export function fnum(n) {
  const s = Number(n).toFixed(3);
  return s === "-0.000" ? "0.000" : s;
}

// Angles carry at most three decimals and no trailing zeros.
export function fangle(n) {
  let s = Number(n).toFixed(3).replace(/\.?0+$/, "");
  if (s === "-0") s = "0";
  return s;
}

const xyz = (p) => Array.isArray(p) ? p : [p.x, p.y, p.z];
export function fpt(p) {
  const [x, y, z] = xyz(p);
  return `x=${fnum(x)} y=${fnum(y)} z=${fnum(z)}`;
}

const DEFAULT_LABEL = {
  straight: "edge", arc: "edge", curve: "edge", circle: "edge",
  plane: "face", cylinder: "face", curved: "face", face: "face",
  click: "click", box: "box", solid: "solid", view: "view", sources: "sources", file: "file",
};

function where(src) {
  return typeof src === "string" && src ? src : "unknown source";
}

export function sourceText(records) {
  return (records || []).map((record) => {
    if (record === null || typeof record !== "object") return "unknown provenance";
    let text = where(record.src);
    if (record.op) text += ` · ${record.op}`;
    const via = record.via;
    if (via && typeof via === "object") text += ` · via ${via.op ? `${via.op} at ` : ""}${where(via.src)}`;
    return text;
  }).join("; ");
}

export function pickBody(pick) {
  switch (pick.kind) {
    case "straight":
      return `${fpt(pick.a)} → ${fpt(pick.b)} · len ${fnum(pick.length ?? dist(pick.a, pick.b))} · straight · dir ${fpt(pick.dir ?? direction(pick.a, pick.b))}`;
    case "arc":
      return `${fpt(pick.a)} → ${fpt(pick.b)} · len ${fnum(pick.length)} · arc r=${fnum(pick.r)} · center ${fpt(pick.center)} · axis ${fpt(pick.axis)}`;
    case "curve":
      return `${fpt(pick.a)} → ${fpt(pick.b)} · len ${fnum(pick.length)} · curve`;
    case "circle":
      return `circle ⌀${fnum(pick.d)} · center ${fpt(pick.center)} · circumference ${fnum(pick.circumference ?? Math.PI * pick.d)} · axis ${fpt(pick.axis)}`;
    case "plane":
      return `plane · n ${fpt(pick.n)} · thru ${fpt(pick.thru)}`;
    case "cylinder":
      return `cylinder · r=${fnum(pick.r)} · axis ${fpt(pick.axis)} · dir ${fpt(pick.dir)}`;
    case "curved":
      return `curved · near ${fpt(pick.near)}`;
    case "face":
    case "click":
      return fpt(pick.point);
    case "box":
      return `${fpt(pick.lo)} to ${fpt(pick.hi)}`;
    case "solid":
      return String(pick.name);
    case "view":
      return `az=${fangle(pick.az)} el=${fangle(pick.el)}`;
    case "sources":
      return sourceText(pick.records);
    case "file":
      return String(pick.path);
    default:
      throw new Error(`unknown pick kind '${pick.kind}'`);
  }
}

export function formatPick(pick) {
  const label = pick.label || DEFAULT_LABEL[pick.kind];
  const words = pick.text ? ` "${String(pick.text).replace(/["“”]/g, "'")}"` : "";
  return `${label}: ${pickBody(pick)}${words}`;
}

// A whole pick text from {file?, picks: [...]}.
export function formatPicks(request) {
  const lines = [];
  if (request.file) lines.push(`file: ${request.file}`);
  for (const pick of request.picks || []) lines.push(formatPick(pick));
  return lines.join("\n");
}

function dist(a, b) {
  const [ax, ay, az] = xyz(a), [bx, by, bz] = xyz(b);
  return Math.hypot(bx - ax, by - ay, bz - az);
}
function direction(a, b) {
  const [ax, ay, az] = xyz(a), [bx, by, bz] = xyz(b);
  const l = Math.hypot(bx - ax, by - ay, bz - az) || 1;
  return [(bx - ax) / l, (by - ay) / l, (bz - az) / l];
}

// --- matching a read pick against the geometry on screen ---
// Both sides are typed picks with [x, y, z] arrays. Lower is better; Infinity means the kinds
// cannot match. A match within MATCH_TOLERANCE (millimetres, roughly) is the same entity.

export const MATCH_TOLERANCE = 0.5;

const d3 = (a, b) => { const [ax, ay, az] = xyz(a), [bx, by, bz] = xyz(b); return Math.hypot(ax - bx, ay - by, az - bz); };
const dot3 = (a, b) => { const [ax, ay, az] = xyz(a), [bx, by, bz] = xyz(b); return ax * bx + ay * by + az * bz; };
const minus = (a, b) => { const [ax, ay, az] = xyz(a), [bx, by, bz] = xyz(b); return [ax - bx, ay - by, az - bz]; };

export function scoreFace(pick, face) {
  if (pick.kind !== face.kind) return Infinity;
  if (pick.kind === "plane") return (1 - Math.abs(dot3(pick.n, face.n))) * 50 + Math.abs(dot3(minus(pick.thru, face.thru), face.n));
  if (pick.kind === "cylinder") {
    const v = minus(pick.axis, face.axis), t = dot3(v, face.dir);
    const [dx, dy, dz] = xyz(face.dir);
    const off = Math.hypot(v[0] - t * dx, v[1] - t * dy, v[2] - t * dz);
    return (1 - Math.abs(dot3(pick.dir, face.dir))) * 50 + Math.abs(pick.r - face.r) + off;
  }
  if (pick.kind === "curved") return d3(pick.near, face.near);
  return Infinity;
}

export function scoreEdge(pick, edge) {
  if (pick.kind === "circle") {
    if (edge.kind !== "circle") return Infinity;
    return d3(pick.center, edge.center) + Math.abs(pick.d - edge.d) / 2;
  }
  if (edge.kind === "circle" || !pick.a || !pick.b) return Infinity;
  let s = Math.min(d3(pick.a, edge.a) + d3(pick.b, edge.b), d3(pick.a, edge.b) + d3(pick.b, edge.a)) / 2;
  if (pick.length != null && edge.length != null) s += 0.25 * Math.abs(pick.length - edge.length);
  if (pick.kind === "arc") {
    if (edge.kind === "straight") return Infinity;
    if (pick.r != null && edge.r != null) s += 0.5 * Math.abs(pick.r - edge.r);
    if (pick.center && edge.center) s += 0.5 * d3(pick.center, edge.center);
  }
  return s;
}

// --- reading ---

const NUM = "(-?\\d+(?:\\.\\d+)?)";
const TRIPLE = /x=(-?\d+(?:\.\d+)?)\s+y=(-?\d+(?:\.\d+)?)\s+z=(-?\d+(?:\.\d+)?)/g;
const WORDS = /\s*["“]([^"“”]*)["”]\s*$/;

function triples(text) {
  return [...text.matchAll(TRIPLE)].map((m) => [parseFloat(m[1]), parseFloat(m[2]), parseFloat(m[3])]);
}
function tripleAfter(text, label) {
  const i = text.indexOf(label);
  return i < 0 ? null : triples(text.slice(i))[0] ?? null;
}
function numAfter(text, re) {
  const m = text.match(re);
  return m ? parseFloat(m[1]) : null;
}

// Reads pick text back into requests: {file, picks, unread}. Lines are recognised by what they
// hold, so a label is optional. A line that holds no pick is returned in `unread` rather than
// dropped.
export function parsePicks(text) {
  let file = null;
  const picks = [], unread = [];
  for (const raw of String(text ?? "").split(/\r?\n/)) {
    const said = raw.trim().match(WORDS);
    const line = said ? raw.trim().slice(0, said.index).trim() : raw.trim();
    if (!line) continue;
    const m = line.match(/^([A-Za-z][\w -]*?)\s*:\s*(.*)$/);
    const label = m ? m[1].toLowerCase() : null;
    const body = m ? m[2] : line;
    const add = (pick) => {
      if (said?.[1].trim()) pick.text = said[1].trim();
      if (m && label !== DEFAULT_LABEL[pick.kind]) pick.label = m[1];
      picks.push(pick);
    };
    if (label === "file") { file = body.trim(); continue; }
    if (label === "solid") { add({ kind: "solid", name: body.trim() }); continue; }
    if (label === "sources" || label?.endsWith(" sources")) { add({ kind: "sources", text: body.trim() }); continue; }
    if (label === "view") {
      const az = numAfter(body, new RegExp(`az=${NUM}`)), el = numAfter(body, new RegExp(`el=${NUM}`));
      if (az !== null && el !== null) add({ kind: "view", az, el });
      else unread.push(raw);
      continue;
    }
    if (label === "box") {
      const [a, b] = triples(body);
      if (a && b) add({ kind: "box", lo: a.map((v, k) => Math.min(v, b[k])), hi: a.map((v, k) => Math.max(v, b[k])) });
      else unread.push(raw);
      continue;
    }
    if (/circle\s*[⌀ø]/i.test(body)) {
      const d = numAfter(body, new RegExp(`[⌀ø]\\s*${NUM}`));
      const center = tripleAfter(body, "center"), axis = tripleAfter(body, "axis");
      const circumference = numAfter(body, new RegExp(`circumference\\s+${NUM}`));
      if (d !== null && center) add({ kind: "circle", d, center, axis, circumference });
      else unread.push(raw);
      continue;
    }
    if (body.includes("→")) {
      const ends = triples(body.split("·")[0]);
      const length = numAfter(body, new RegExp(`len\\s+${NUM}`));
      if (ends.length < 2) { unread.push(raw); continue; }
      const [a, b] = ends;
      if (/\barc\b/.test(body)) {
        add({ kind: "arc", a, b, length, r: numAfter(body, new RegExp(`r=${NUM}`)), center: tripleAfter(body, "center"), axis: tripleAfter(body, "axis") });
      } else if (/\bstraight\b/.test(body)) {
        add({ kind: "straight", a, b, length, dir: tripleAfter(body, "dir") });
      } else add({ kind: "curve", a, b, length });
      continue;
    }
    if (/\bplane\b/.test(body)) {
      const n = tripleAfter(body, "n "), thru = tripleAfter(body, "thru");
      if (n && thru) add({ kind: "plane", n, thru });
      else unread.push(raw);
      continue;
    }
    if (/\bcylinder\b/.test(body)) {
      const r = numAfter(body, new RegExp(`r=${NUM}`)), axis = tripleAfter(body, "axis"), dir = tripleAfter(body, "dir");
      if (r !== null && axis && dir) add({ kind: "cylinder", r, axis, dir });
      else unread.push(raw);
      continue;
    }
    if (/\bcurved\b/.test(body)) {
      const near = tripleAfter(body, "near");
      if (near) add({ kind: "curved", near });
      else unread.push(raw);
      continue;
    }
    const pts = triples(body);
    if (pts.length === 1 && label?.startsWith("face")) { add({ kind: "face", point: pts[0] }); continue; }
    if (pts.length) { for (const point of pts) add({ kind: "click", point }); continue; }
    unread.push(raw);
  }
  return { file, picks, unread };
}
