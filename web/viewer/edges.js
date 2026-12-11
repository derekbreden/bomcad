// Edge chains of one solid. With CAD face ranges, an edge is where two different faces meet;
// a tessellation segment shared by triangles of two faces lies on one, and segments are grouped
// by their face pair and chained end to end, so chains break at true CAD vertices. A solid
// without face ranges gets its creases instead: segments whose two triangles turn by more than
// CREASE_DEG, and open boundaries. Vertices are welded by position, since tessellation duplicates
// them along face boundaries.

const QUANT = 1e4;
export const CREASE_DEG = 30;

function tableSize(entries) {
  return 2 ** Math.ceil(Math.log2(Math.max(1, entries * 1.5)));
}

// Welded vertex ids, 1-based: the id of a vertex is 1 + the first vertex index at its position.
function welder(pos) {
  const ids = new Uint32Array(pos.length / 3);
  const table = new Uint32Array(tableSize(ids.length));
  const mask = table.length - 1;
  return (index) => {
    if (ids[index]) return ids[index];
    const i = index * 3;
    const x = Math.round(pos[i] * QUANT), y = Math.round(pos[i + 1] * QUANT), z = Math.round(pos[i + 2] * QUANT);
    let slot = (Math.imul(x, 73856093) ^ Math.imul(y, 19349663) ^ Math.imul(z, 83492791)) & mask;
    while (table[slot]) {
      const j = (table[slot] - 1) * 3;
      if (x === Math.round(pos[j] * QUANT) && y === Math.round(pos[j + 1] * QUANT) && z === Math.round(pos[j + 2] * QUANT)) {
        ids[index] = table[slot];
        return ids[index];
      }
      slot = (slot + 1) & mask;
    }
    table[slot] = index + 1;
    ids[index] = index + 1;
    return ids[index];
  };
}

// Every undirected welded segment once, with the triangles on each side:
// {a, b, t0, t1} where t1 is -1 for an open boundary.
function segmentTable(pos, idx) {
  const id = welder(pos);
  const slots = new Uint32Array(tableSize(idx.length));
  const mask = slots.length - 1;
  const segs = new Int32Array(idx.length * 4);
  let n = 0;
  const triangles = idx.length / 3;
  for (let t = 0; t < triangles; t++) {
    const a = id(idx[t * 3]), b = id(idx[t * 3 + 1]), c = id(idx[t * 3 + 2]);
    if (a === b || b === c || a === c) continue;
    for (const [p, q] of [[a, b], [b, c], [c, a]]) {
      let slot = (Math.imul(Math.min(p, q), 73856093) ^ Math.imul(Math.max(p, q), 19349663)) & mask;
      let found = false;
      while (slots[slot]) {
        const i = (slots[slot] - 1) * 4;
        if ((segs[i] === p && segs[i + 1] === q) || (segs[i] === q && segs[i + 1] === p)) {
          if (segs[i + 3] === -1) segs[i + 3] = t;
          found = true;
          break;
        }
        slot = (slot + 1) & mask;
      }
      if (found) continue;
      slots[slot] = n / 4 + 1;
      segs[n++] = p; segs[n++] = q; segs[n++] = t; segs[n++] = -1;
    }
  }
  return segs.subarray(0, n);
}

function triangleNormal(pos, idx, t) {
  const a = idx[t * 3] * 3, b = idx[t * 3 + 1] * 3, c = idx[t * 3 + 2] * 3;
  const ux = pos[b] - pos[a], uy = pos[b + 1] - pos[a + 1], uz = pos[b + 2] - pos[a + 2];
  const vx = pos[c] - pos[a], vy = pos[c + 1] - pos[a + 1], vz = pos[c + 2] - pos[a + 2];
  const nx = uy * vz - uz * vy, ny = uz * vx - ux * vz, nz = ux * vy - uy * vx;
  const l = Math.hypot(nx, ny, nz) || 1;
  return [nx / l, ny / l, nz / l];
}

// Chains one group of segments into polylines of welded ids. A chain walks through vertices
// joined to exactly two segments and stops anywhere else; closed loops return to their start.
export function chainSegments(segs) {
  const adj = new Map();
  const link = (n, to, i) => {
    let list = adj.get(n);
    if (!list) adj.set(n, list = []);
    list.push({ to, i });
  };
  segs.forEach((s, i) => { link(s.a, s.b, i); link(s.b, s.a, i); });
  const used = new Uint8Array(segs.length);
  const out = [];
  const starts = [...adj.keys()].filter((n) => adj.get(n).length !== 2).concat([...adj.keys()]);
  for (const start of starts) {
    let edge = adj.get(start).find((e) => !used[e.i]);
    while (edge) {
      let cur = start;
      const path = [cur];
      while (edge) {
        used[edge.i] = 1;
        cur = edge.to;
        path.push(cur);
        const around = adj.get(cur);
        if (around.length !== 2) break;
        edge = around.find((e) => !used[e.i]);
      }
      if (path.length >= 2) out.push(path);
      edge = adj.get(start).find((e) => !used[e.i]);
    }
  }
  return out;
}

// The chains of one solid, packed for transfer:
//   points  f32 xyz per chain vertex      lines  u32 pairs into points (for drawing)
//   starts  u32 first point of each chain, plus one past the end
//   pairs   i32 the two faces each chain divides (-1 where the solid states no faces)
//   boxes   f32 min xyz, max xyz per chain
export function solidEdges(pos, idx, faces) {
  const segs = segmentTable(pos, idx);
  const groups = new Map();
  const put = (key, a, b, pair) => {
    let g = groups.get(key);
    if (!g) groups.set(key, g = { pair, segs: [] });
    g.segs.push({ a, b });
  };
  if (faces && faces.length) {
    const triFace = new Int32Array(idx.length / 3).fill(-1);
    for (let f = 0; f < faces.length; f += 2) triFace.fill(f / 2, faces[f], faces[f + 1] + 1);
    for (let i = 0; i < segs.length; i += 4) {
      const t1 = segs[i + 3];
      const f0 = triFace[segs[i + 2]], f1 = t1 < 0 ? -1 : triFace[t1];
      if (f0 === f1) continue;
      const lo = Math.min(f0, f1), hi = Math.max(f0, f1);
      put(`${lo},${hi}`, segs[i], segs[i + 1], [lo, hi]);
    }
  } else {
    const limit = Math.cos((CREASE_DEG * Math.PI) / 180);
    for (let i = 0; i < segs.length; i += 4) {
      const t1 = segs[i + 3];
      if (t1 >= 0) {
        const n0 = triangleNormal(pos, idx, segs[i + 2]), n1 = triangleNormal(pos, idx, t1);
        if (n0[0] * n1[0] + n0[1] * n1[1] + n0[2] * n1[2] > limit) continue;
      }
      put("crease", segs[i], segs[i + 1], [-1, -1]);
    }
  }
  const chains = [];
  let vertices = 0;
  for (const { pair, segs: list } of groups.values()) {
    for (const path of chainSegments(list)) {
      chains.push({ path, pair });
      vertices += path.length;
    }
  }
  const points = new Float32Array(vertices * 3);
  const lines = new Uint32Array((vertices - chains.length) * 2);
  const starts = new Uint32Array(chains.length + 1);
  const pairs = new Int32Array(chains.length * 2);
  const boxes = new Float32Array(chains.length * 6);
  let vertex = 0, line = 0;
  chains.forEach(({ path, pair }, e) => {
    starts[e] = vertex;
    pairs[e * 2] = pair[0]; pairs[e * 2 + 1] = pair[1];
    const box = [Infinity, Infinity, Infinity, -Infinity, -Infinity, -Infinity];
    for (const id of path) {
      const v = (id - 1) * 3;
      for (let k = 0; k < 3; k++) {
        const c = pos[v + k];
        points[vertex * 3 + k] = c;
        if (c < box[k]) box[k] = c;
        if (c > box[k + 3]) box[k + 3] = c;
      }
      if (vertex > starts[e]) { lines[line++] = vertex - 1; lines[line++] = vertex; }
      vertex++;
    }
    boxes.set(box, e * 6);
  });
  starts[chains.length] = vertex;
  return { points, lines, starts, pairs, boxes };
}
