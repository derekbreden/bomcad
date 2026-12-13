// The face-like region under a click on a solid that states no CAD faces, as most STL, OBJ and
// GLB files are, read as the app's 3D view and `bomcad pick read` read it
// (`crates/render/src/probe.rs`, `Probe::region` and `Probe::region_kind`): the flat region
// around the clicked triangle (neighbours within 1° of its normal whose corners lie within
// 0.05 mm of its plane); when that holds fewer than three triangles and the smooth region around
// it, bounded by 30° creases, holds more, the click is on a facet of a curved surface and the
// region is that smooth one. `crates/render/fixtures/regions.json` pins both to the same answers.
import { classifyTriangles, cross, dot, sub, vec, at } from "./fit.js";

export const FLAT_COS = 0.9998476951563913; // cos 1°
export const FLAT_OFF_MM = 0.05;
export const FLAT_MIN_TRIANGLES = 3;
export const CREASE_COS = 0.8660254037844386; // cos 30°

// What growing regions on one solid needs: each triangle's welded corners and normal, and the
// triangles at each welded vertex. Vertices are welded on a 1e-4 mm lattice.
export function regionIndex(pos, idx) {
  const round = (x) => Math.sign(x) * Math.round(Math.abs(x));
  const weld = new Map();
  const id = new Uint32Array(pos.length / 3);
  for (let v = 0; v < id.length; v++) {
    const key = `${round(pos[v * 3] * 1e4)},${round(pos[v * 3 + 1] * 1e4)},${round(pos[v * 3 + 2] * 1e4)}`;
    let w = weld.get(key);
    if (w === undefined) { w = weld.size; weld.set(key, w); }
    id[v] = w;
  }
  const atVertex = Array.from({ length: weld.size }, () => []);
  const triangles = idx.length / 3;
  const corners = new Uint32Array(triangles * 3);
  const normals = [];
  for (let t = 0; t < triangles; t++) {
    for (let k = 0; k < 3; k++) {
      const w = id[idx[t * 3 + k]];
      corners[t * 3 + k] = w;
      const list = atVertex[w];
      if (list[list.length - 1] !== t) list.push(t);
    }
    const a = at(pos, idx[t * 3]), b = at(pos, idx[t * 3 + 1]), c = at(pos, idx[t * 3 + 2]);
    const n = cross(sub(b, a), sub(c, a));
    const r = 1 / Math.sqrt(dot(n, n));
    normals.push(Number.isFinite(r) && r > 0 ? vec(n.x * r, n.y * r, n.z * r) : vec(0, 0, 0));
  }
  return { pos, idx, corners, normals, atVertex };
}

// The sorted triangles of the region holding triangle `t`.
export function regionAt(index, t) {
  const { pos, idx, corners, normals, atVertex } = index;
  const grow = (joins) => {
    const seen = new Uint8Array(normals.length);
    const stack = [t], out = [];
    seen[t] = 1;
    while (stack.length) {
      const i = stack.pop();
      out.push(i);
      for (let k = 0; k < 3; k++) {
        for (const j of atVertex[corners[i * 3 + k]]) {
          if (!seen[j] && joins(i, j)) { seen[j] = 1; stack.push(j); }
        }
      }
    }
    return out.sort((a, b) => a - b);
  };
  const n = normals[t], origin = at(pos, idx[t * 3]);
  const onPlane = (j) => {
    for (let k = 0; k < 3; k++) if (Math.abs(dot(sub(at(pos, idx[j * 3 + k]), origin), n)) > FLAT_OFF_MM) return false;
    return true;
  };
  const flat = grow((_, j) => dot(normals[j], n) >= FLAT_COS && onPlane(j));
  if (flat.length >= FLAT_MIN_TRIANGLES) return flat;
  const smooth = grow((i, j) => dot(normals[i], normals[j]) >= CREASE_COS);
  return smooth.length > flat.length ? smooth : flat;
}

// What a region is (plane, cylinder or curved), from the triangles' own normals: a file without
// faces often smooths its vertex normals across edges. A plane passes through `point` and a
// curved surface is near it, the point clicked, as the app writes them.
export function regionKind(pos, idx, triangles, point) {
  const stride = Math.max(1, Math.ceil(triangles.length / 300));
  const sample = [];
  for (let i = 0; i < triangles.length; i += stride) sample.push(triangles[i]);
  const kind = classifyTriangles(pos, null, idx, sample);
  if (kind.kind === "plane") return { kind: "plane", n: kind.n, thru: point };
  if (kind.kind === "curved") return { kind: "curved", near: point };
  return kind;
}

// The triangles of a sorted list as inclusive ranges [first, last].
export function ranges(triangles) {
  const out = [];
  for (const t of triangles) {
    const last = out[out.length - 1];
    if (last && last[1] + 1 === t) last[1] = t;
    else out.push([t, t]);
  }
  return out;
}

// The few words the app shows beside a solid's name for a face.
export function faceWords(face, fnum) {
  if (face.kind === "plane") return "plane";
  if (face.kind === "cylinder") return `cylinder ⌀${fnum(face.r * 2)}`;
  return "curved face";
}
