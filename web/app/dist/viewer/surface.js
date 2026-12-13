// Ray and point queries against a solid's own triangles. Triangles are grouped in runs of
// CHUNK in file order, each run with its bounding box, so a query tests only the runs near it
// and reports the triangle number the file uses.

export const CHUNK = 64;

export function buildChunks(pos, idx) {
  const triangles = idx.length / 3;
  const boxes = new Float32Array(Math.ceil(triangles / CHUNK) * 6);
  for (let c = 0; c * CHUNK < triangles; c++) {
    let x0 = Infinity, y0 = Infinity, z0 = Infinity, x1 = -Infinity, y1 = -Infinity, z1 = -Infinity;
    const end = Math.min((c + 1) * CHUNK, triangles) * 3;
    for (let i = c * CHUNK * 3; i < end; i++) {
      const j = idx[i] * 3;
      const x = pos[j], y = pos[j + 1], z = pos[j + 2];
      if (x < x0) x0 = x; if (y < y0) y0 = y; if (z < z0) z0 = z;
      if (x > x1) x1 = x; if (y > y1) y1 = y; if (z > z1) z1 = z;
    }
    boxes.set([x0, y0, z0, x1, y1, z1], c * 6);
  }
  return boxes;
}

// Distance along the ray to the box, or Infinity when it misses within `far`.
export function rayBox(o, inv, b, k, far) {
  let t0 = 0, t1 = far;
  for (let a = 0; a < 3; a++) {
    const o_ = a === 0 ? o.x : a === 1 ? o.y : o.z;
    const i_ = a === 0 ? inv.x : a === 1 ? inv.y : inv.z;
    let n = (b[k + a] - o_) * i_, f = (b[k + 3 + a] - o_) * i_;
    if (n > f) [n, f] = [f, n];
    if (Number.isNaN(n)) n = -Infinity;
    if (Number.isNaN(f)) f = Infinity;
    if (n > t0) t0 = n;
    if (f < t1) t1 = f;
    if (t0 > t1) return Infinity;
  }
  return t0;
}

// The nearest triangle the ray (origin o, unit direction d) meets within `far`, two-sided:
// {t, triangle} or null.
export function raycastSolid(o, d, pos, idx, boxes, far = Infinity) {
  const inv = { x: 1 / d.x, y: 1 / d.y, z: 1 / d.z };
  let best = null, bestT = far;
  const triangles = idx.length / 3;
  for (let c = 0; c * 6 < boxes.length; c++) {
    if (rayBox(o, inv, boxes, c * 6, bestT) === Infinity) continue;
    const end = Math.min((c + 1) * CHUNK, triangles);
    for (let t = c * CHUNK; t < end; t++) {
      const a = idx[t * 3] * 3, b = idx[t * 3 + 1] * 3, cc = idx[t * 3 + 2] * 3;
      const e1x = pos[b] - pos[a], e1y = pos[b + 1] - pos[a + 1], e1z = pos[b + 2] - pos[a + 2];
      const e2x = pos[cc] - pos[a], e2y = pos[cc + 1] - pos[a + 1], e2z = pos[cc + 2] - pos[a + 2];
      const px = d.y * e2z - d.z * e2y, py = d.z * e2x - d.x * e2z, pz = d.x * e2y - d.y * e2x;
      const det = e1x * px + e1y * py + e1z * pz;
      if (Math.abs(det) < 1e-12) continue;
      const id = 1 / det;
      const sx = o.x - pos[a], sy = o.y - pos[a + 1], sz = o.z - pos[a + 2];
      const u = (sx * px + sy * py + sz * pz) * id;
      if (u < 0 || u > 1) continue;
      const qx = sy * e1z - sz * e1y, qy = sz * e1x - sx * e1z, qz = sx * e1y - sy * e1x;
      const v = (d.x * qx + d.y * qy + d.z * qz) * id;
      if (v < 0 || u + v > 1) continue;
      const hit = (e2x * qx + e2y * qy + e2z * qz) * id;
      if (hit > 1e-9 && hit < bestT) { bestT = hit; best = { t: hit, triangle: t }; }
    }
  }
  return best;
}

// The triangle nearest point p within `tol`: {distance, triangle} or null.
export function nearestTriangle(p, pos, idx, boxes, tol) {
  let best = null, bestD = tol;
  const triangles = idx.length / 3;
  for (let c = 0; c * 6 < boxes.length; c++) {
    const k = c * 6;
    if (p.x < boxes[k] - bestD || p.y < boxes[k + 1] - bestD || p.z < boxes[k + 2] - bestD
        || p.x > boxes[k + 3] + bestD || p.y > boxes[k + 4] + bestD || p.z > boxes[k + 5] + bestD) continue;
    const end = Math.min((c + 1) * CHUNK, triangles);
    for (let t = c * CHUNK; t < end; t++) {
      const d = pointTriangleDistance(p, pos, idx[t * 3] * 3, idx[t * 3 + 1] * 3, idx[t * 3 + 2] * 3);
      if (d < bestD) { bestD = d; best = { distance: d, triangle: t }; }
    }
  }
  return best;
}

// Ericson's closest point on a triangle.
function pointTriangleDistance(p, pos, ia, ib, ic) {
  const a = [pos[ia], pos[ia + 1], pos[ia + 2]], b = [pos[ib], pos[ib + 1], pos[ib + 2]], c = [pos[ic], pos[ic + 1], pos[ic + 2]];
  const P = [p.x, p.y, p.z];
  const sub = (u, v) => [u[0] - v[0], u[1] - v[1], u[2] - v[2]];
  const dt = (u, v) => u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
  const ab = sub(b, a), ac = sub(c, a), ap = sub(P, a);
  const d1 = dt(ab, ap), d2 = dt(ac, ap);
  const len = (q) => Math.hypot(P[0] - q[0], P[1] - q[1], P[2] - q[2]);
  const along = (o, e, s) => [o[0] + e[0] * s, o[1] + e[1] * s, o[2] + e[2] * s];
  if (d1 <= 0 && d2 <= 0) return len(a);
  const bp = sub(P, b), d3 = dt(ab, bp), d4 = dt(ac, bp);
  if (d3 >= 0 && d4 <= d3) return len(b);
  const vc = d1 * d4 - d3 * d2;
  if (vc <= 0 && d1 >= 0 && d3 <= 0) return len(along(a, ab, d1 / (d1 - d3)));
  const cp = sub(P, c), d5 = dt(ab, cp), d6 = dt(ac, cp);
  if (d6 >= 0 && d5 <= d6) return len(c);
  const vb = d5 * d2 - d1 * d6;
  if (vb <= 0 && d2 >= 0 && d6 <= 0) return len(along(a, ac, d2 / (d2 - d6)));
  const va = d3 * d6 - d5 * d4;
  if (va <= 0 && d4 - d3 >= 0 && d5 - d6 >= 0) return len(along(b, sub(c, b), (d4 - d3) / ((d4 - d3) + (d5 - d6))));
  const denom = 1 / (va + vb + vc);
  const v = vb * denom, w = vc * denom;
  return len([a[0] + ab[0] * v + ac[0] * w, a[1] + ab[1] * v + ac[1] * w, a[2] + ab[2] * v + ac[2] * w]);
}
