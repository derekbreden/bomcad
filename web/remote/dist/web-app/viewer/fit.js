// Geometry read off triangles: what a CAD face is (plane, cylinder, curved) and what an edge
// chain is (straight, circle, arc, curve). Points are plain {x, y, z} objects in millimetres.

export const ROUND_FIT_RESIDUAL_MAX_MM = 0.5;
export const ROUND_FIT_MIN_SWEEP_DEG = 2.0;
export const ARC_FIT_LENGTH_REL = 0.02;
export const ARC_FIT_LENGTH_MIN_MM = 0.05;
export const STRAIGHT_TOL_MM = 1e-3;

// --- small vector helpers ---
export const vec = (x, y, z) => ({ x, y, z });
export const add = (a, b) => vec(a.x + b.x, a.y + b.y, a.z + b.z);
export const sub = (a, b) => vec(a.x - b.x, a.y - b.y, a.z - b.z);
export const scale = (a, s) => vec(a.x * s, a.y * s, a.z * s);
export const dot = (a, b) => a.x * b.x + a.y * b.y + a.z * b.z;
export const cross = (a, b) => vec(a.y * b.z - a.z * b.y, a.z * b.x - a.x * b.z, a.x * b.y - a.y * b.x);
export const length = (a) => Math.hypot(a.x, a.y, a.z);
export const distance = (a, b) => Math.hypot(a.x - b.x, a.y - b.y, a.z - b.z);
export const normalize = (a) => { const l = length(a) || 1; return vec(a.x / l, a.y / l, a.z / l); };
export const at = (array, i) => vec(array[i * 3], array[i * 3 + 1], array[i * 3 + 2]);

// A round fit is taken only when its residual stays under a hard cap and the sampled patch
// subtends enough of the circle for its curvature to have been measured at all: a near-flat
// patch fits a giant circle with no residual.
export function roundFitMeasured(radius, span, residual) {
  if (![radius, span, residual].every(Number.isFinite)) return false;
  if (radius <= 1e-3 || span <= 0 || residual < 0) return false;
  const limit = Math.min(ROUND_FIT_RESIDUAL_MAX_MM, Math.max(0.05, 0.02 * radius));
  if (residual > limit) return false;
  const sweep = 2 * Math.asin(Math.min(1, span / (2 * radius))) * (180 / Math.PI);
  return sweep >= ROUND_FIT_MIN_SWEEP_DEG;
}

// An arc of radius r on chord c runs r·θ (minor) or r·(2π − θ) (major), θ = 2 asin(c / 2r).
// A path length matching neither is not an arc, whatever three of its points lie on.
export function arcFitMeasured(radius, chord, pathLength) {
  if (![radius, chord, pathLength].every(Number.isFinite)) return false;
  if (radius <= 1e-3 || pathLength <= 0 || chord < 0) return false;
  if (chord > 2 * radius + ROUND_FIT_RESIDUAL_MAX_MM) return false;
  const theta = 2 * Math.asin(Math.min(1, chord / (2 * radius)));
  const tol = Math.max(ARC_FIT_LENGTH_MIN_MM, ARC_FIT_LENGTH_REL * pathLength);
  return Math.abs(pathLength - radius * theta) <= tol || Math.abs(pathLength - radius * (2 * Math.PI - theta)) <= tol;
}

// The circle through three points: {center, radius, axis}, or null when they are collinear.
export function circleThrough(p1, p2, p3) {
  const ab = sub(p2, p1), ac = sub(p3, p1);
  const n = cross(ab, ac);
  const n2 = dot(n, n);
  if (n2 < 1e-12) return null;
  const term = add(scale(cross(n, ab), dot(ac, ac)), scale(cross(ac, n), dot(ab, ab)));
  const center = add(p1, scale(term, 1 / (2 * n2)));
  return { center, radius: distance(center, p1), axis: normalize(n) };
}

// The circle through a polyline's ends and middle, kept only if every point sits on it.
export function fitCircle(points) {
  const fit = circleThrough(points[0], points[Math.floor(points.length / 2)], points[points.length - 1]);
  if (!fit) return null;
  let residual = 0;
  const lo = { ...points[0] }, hi = { ...points[0] };
  for (const p of points) {
    residual = Math.max(residual, Math.abs(distance(p, fit.center) - fit.radius));
    lo.x = Math.min(lo.x, p.x); lo.y = Math.min(lo.y, p.y); lo.z = Math.min(lo.z, p.z);
    hi.x = Math.max(hi.x, p.x); hi.y = Math.max(hi.y, p.y); hi.z = Math.max(hi.z, p.z);
  }
  if (!roundFitMeasured(fit.radius, distance(hi, lo), residual)) return null;
  return { ...fit, residual };
}

// One edge chain as a record: {kind: "straight"|"circle"|"arc"|"curve", a, b, length,
// segments, ...}. A closed chain is a circle; an open one is straight when every point lies
// within STRAIGHT_TOL_MM of its chord.
export function classifyEdge(points) {
  const a = points[0], b = points[points.length - 1];
  let len = 0;
  for (let i = 1; i < points.length; i++) len += distance(points[i], points[i - 1]);
  const segments = points.length - 1;
  if (points.length > 2 && distance(a, b) < 1e-3) {
    let center = vec(0, 0, 0);
    for (let i = 0; i < segments; i++) center = add(center, points[i]);
    center = scale(center, 1 / segments);
    let r = 0;
    for (let i = 0; i < segments; i++) r += distance(points[i], center);
    const k = Math.max(1, Math.floor(segments / 4));
    const axis = normalize(cross(sub(points[0], center), sub(points[k], center)));
    return { kind: "circle", points, a, b, length: len, segments, center, radius: r / segments, axis };
  }
  if (isStraight(points)) {
    return { kind: "straight", points, a, b, length: len, segments, dir: normalize(sub(b, a)) };
  }
  const fit = fitCircle(points);
  if (fit && arcFitMeasured(fit.radius, distance(a, b), len)) {
    return { kind: "arc", points, a, b, length: len, segments, center: fit.center, radius: fit.radius, axis: fit.axis, residual: fit.residual };
  }
  return { kind: "curve", points, a, b, length: len, segments };
}

export function isStraight(points, tol = STRAIGHT_TOL_MM) {
  const a = points[0], b = points[points.length - 1];
  const ab = sub(b, a);
  const l2 = dot(ab, ab);
  if (!l2) return false;
  for (const p of points) {
    const t = dot(sub(p, a), ab) / l2;
    if (distance(p, add(a, scale(ab, t))) >= tol) return false;
  }
  return true;
}

// What one CAD face (inclusive triangle range first..last) is, from its sampled vertices and
// normals: {kind: "plane", n, thru} when the normals agree and the points are coplanar;
// {kind: "cylinder", r, axis, dir} when an axis perpendicular to every normal exists and the
// points ring it at one radius (Kåsa least-squares circle in the axis-normal plane); otherwise
// {kind: "curved", near}.
export function classifyFace(pos, nrm, idx, first, last) {
  const stride = Math.max(1, Math.ceil((last - first + 1) / 300));
  const sample = [];
  for (let t = first; t <= last; t += stride) sample.push(t);
  return classifyTriangles(pos, nrm, idx, sample);
}

// classifyFace over the triangles of `sample`, reading the vertex normals `nrm`, or the
// triangles' own normals when `nrm` is null.
export function classifyTriangles(pos, nrm, idx, sample) {
  const seen = new Set();
  const pts = [], nrms = [];
  for (const t of sample) {
    for (let k = 0; k < 3; k++) {
      const v = idx[t * 3 + k];
      if (seen.has(v)) continue;
      seen.add(v);
      pts.push(at(pos, v));
      if (nrm) {
        const n = at(nrm, v);
        if (dot(n, n) > 1e-12) nrms.push(normalize(n));
      }
    }
  }
  let centroid = vec(0, 0, 0);
  for (const p of pts) centroid = add(centroid, p);
  if (pts.length) centroid = scale(centroid, 1 / pts.length);
  if (pts.length < 3) return { kind: "curved", near: centroid };
  if (!nrms.length) {
    for (const t of sample) {
      const a = at(pos, idx[t * 3]), b = at(pos, idx[t * 3 + 1]), c = at(pos, idx[t * 3 + 2]);
      const n = cross(sub(b, a), sub(c, a));
      if (dot(n, n) > 1e-12) nrms.push(normalize(n));
    }
    if (!nrms.length) return { kind: "curved", near: centroid };
  }

  let navg = vec(0, 0, 0);
  for (const n of nrms) navg = add(navg, n);
  if (dot(navg, navg) > 1e-9) {
    navg = normalize(navg);
    if (nrms.every((n) => Math.abs(dot(n, navg)) >= 0.999)) {
      let off = 0;
      for (const p of pts) off = Math.max(off, Math.abs(dot(sub(p, centroid), navg)));
      if (off < 0.02) return { kind: "plane", n: navg, thru: centroid };
    }
  }

  let axis = vec(0, 0, 0);
  const n0 = nrms[0];
  for (let i = 1; i < nrms.length; i++) {
    let c = cross(n0, nrms[i]);
    if (dot(c, c) < 1e-6) continue;
    if (dot(axis, axis) > 0 && dot(c, axis) < 0) c = scale(c, -1);
    axis = add(axis, c);
  }
  if (dot(axis, axis) > 1e-9) {
    axis = normalize(axis);
    if (nrms.every((n) => Math.abs(dot(n, axis)) <= 0.02)) {
      const u = normalize(cross(axis, Math.abs(axis.x) > 0.9 ? vec(0, 1, 0) : vec(1, 0, 0)));
      const v = cross(axis, u);
      const xy = pts.map((p) => { const d = sub(p, centroid); return [dot(d, u), dot(d, v)]; });
      const fit = kasaCircle(xy);
      if (fit) {
        let res = 0, xlo = Infinity, xhi = -Infinity, ylo = Infinity, yhi = -Infinity;
        for (const [x, y] of xy) {
          res = Math.max(res, Math.abs(Math.hypot(x - fit.cx, y - fit.cy) - fit.r));
          xlo = Math.min(xlo, x); xhi = Math.max(xhi, x); ylo = Math.min(ylo, y); yhi = Math.max(yhi, y);
        }
        // The chord is taken in the axis-normal plane: the axial run of a cylinder is not arc.
        if (roundFitMeasured(fit.r, Math.hypot(xhi - xlo, yhi - ylo), res)) {
          return { kind: "cylinder", r: fit.r, axis: add(add(centroid, scale(u, fit.cx)), scale(v, fit.cy)), dir: axis };
        }
      }
    }
  }
  return { kind: "curved", near: centroid };
}

// A face record (classifyFace's) as the typed pick it is written as, points as [x, y, z].
export function facePick(face) {
  const xyz = (p) => [p.x, p.y, p.z];
  if (face.kind === "plane") return { kind: "plane", n: xyz(face.n), thru: xyz(face.thru) };
  if (face.kind === "cylinder") return { kind: "cylinder", r: face.r, axis: xyz(face.axis), dir: xyz(face.dir) };
  return { kind: "curved", near: xyz(face.near) };
}

// Least-squares circle x² + y² = A·x + B·y + C; centre (A/2, B/2).
export function kasaCircle(xy) {
  let Sxx = 0, Sxy = 0, Syy = 0, Sx = 0, Sy = 0, Sxz = 0, Syz = 0, Sz = 0;
  for (const [x, y] of xy) {
    const z = x * x + y * y;
    Sxx += x * x; Sxy += x * y; Syy += y * y; Sx += x; Sy += y; Sxz += x * z; Syz += y * z; Sz += z;
  }
  const N = xy.length;
  const det3 = (m) => m[0] * (m[4] * m[8] - m[5] * m[7]) - m[1] * (m[3] * m[8] - m[5] * m[6]) + m[2] * (m[3] * m[7] - m[4] * m[6]);
  const D = det3([Sxx, Sxy, Sx, Sxy, Syy, Sy, Sx, Sy, N]);
  if (Math.abs(D) <= 1e-9) return null;
  const A = det3([Sxz, Sxy, Sx, Syz, Syy, Sy, Sz, Sy, N]) / D;
  const B = det3([Sxx, Sxz, Sx, Sxy, Syz, Sy, Sx, Sz, N]) / D;
  const C = det3([Sxx, Sxy, Sxz, Sxy, Syy, Syz, Sx, Sy, Sz]) / D;
  const cx = A / 2, cy = B / 2;
  return { cx, cy, r: Math.sqrt(Math.max(0, C + cx * cx + cy * cy)) };
}

// The face holding triangle `t` in ascending, disjoint inclusive ranges [first0, last0, ...];
// -1 when none does.
export function faceAtTriangle(faces, t) {
  let lo = 0, hi = faces.length / 2;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (t < faces[mid * 2]) hi = mid;
    else if (t > faces[mid * 2 + 1]) lo = mid + 1;
    else return mid;
  }
  return -1;
}
