// The fitting functions read geometry built here, where the answer is known.
import { test } from "node:test";
import assert from "node:assert/strict";
import { circleThrough, fitCircle, classifyEdge, classifyFace, isStraight, roundFitMeasured, arcFitMeasured, faceAtTriangle, vec } from "../fit.js";
import { solidEdges } from "../edges.js";

const near = (a, b, tol = 1e-6, what = "") => assert.ok(Math.abs(a - b) <= tol, `${what} ${a} is not ${b}`);
const nearPoint = (p, q, tol = 1e-6) => { near(p.x, q.x, tol, "x"); near(p.y, q.y, tol, "y"); near(p.z, q.z, tol, "z"); };

test("the circle through three points", () => {
  const c = circleThrough(vec(5, 0, 2), vec(0, 5, 2), vec(-5, 0, 2));
  nearPoint(c.center, vec(0, 0, 2));
  near(c.radius, 5);
  near(Math.abs(c.axis.z), 1);
  assert.equal(circleThrough(vec(0, 0, 0), vec(1, 1, 1), vec(2, 2, 2)), null);
});

const arcPoints = (r, from, to, n, center = vec(0, 0, 0)) =>
  Array.from({ length: n + 1 }, (_, i) => {
    const t = from + ((to - from) * i) / n;
    return vec(center.x + r * Math.cos(t), center.y + r * Math.sin(t), center.z);
  });

test("a quarter arc fits its circle and is classified as an arc", () => {
  const points = arcPoints(3, 0, Math.PI / 2, 24, vec(7, 2, -2));
  const fit = fitCircle(points);
  near(fit.radius, 3, 1e-9);
  nearPoint(fit.center, vec(7, 2, -2), 1e-9);
  const edge = classifyEdge(points);
  assert.equal(edge.kind, "arc");
  near(edge.length, (3 * Math.PI) / 2, 0.01);
});

test("uneven spacing around a rim preserves its center, radius and axis", () => {
  const center = vec(0, 0, 2);
  const points = [...arcPoints(2, 0, Math.PI, 48, center), ...arcPoints(2, Math.PI, 2 * Math.PI, 16, center).slice(1)];
  const edge = classifyEdge(points);
  assert.equal(edge.kind, "circle");
  near(edge.radius, 2, 1e-9);
  nearPoint(edge.center, center, 1e-9);
  near(Math.abs(edge.axis.z), 1, 1e-9);
});

test("an oval and a square rim have no circular diameter", () => {
  const oval = arcPoints(10, 0, 2 * Math.PI, 64).map(p => vec(p.x, p.y / 2, 0));
  assert.equal(classifyEdge(oval).kind, "curve");
  assert.equal(classifyEdge(arcPoints(10, 0, 2 * Math.PI, 4)).kind, "curve");
});

test("an arc must stay both in plane and on radius", () => {
  const arc = arcPoints(10, 0, Math.PI, 32);
  const lifted = arc.map((p, i) => i === 4 ? vec(p.x, p.y, 0.1) : p);
  const oval = arc.map(p => vec(p.x, p.y * 0.995, 0));
  assert.equal(classifyEdge(lifted).kind, "curve");
  assert.equal(classifyEdge(oval).kind, "curve");
});

test("straight edges are detected and bent ones are not", () => {
  const straight = [vec(0, 0, 0), vec(1, 1, 0), vec(2, 2, 0), vec(5, 5, 0)];
  assert.ok(isStraight(straight));
  assert.equal(classifyEdge(straight).kind, "straight");
  near(classifyEdge(straight).dir.x, Math.SQRT1_2);
  const bent = [vec(0, 0, 0), vec(1, 0.01, 0), vec(2, 0, 0)];
  assert.ok(!isStraight(bent));
  assert.notEqual(classifyEdge(bent).kind, "straight");
});

test("two straight runs meeting at a corner are a curve, not an invented arc", () => {
  const edge = classifyEdge([vec(0, 0, 0), vec(5, 0, 0), vec(5, 5, 0)]);
  assert.equal(edge.kind, "curve");
});

test("a shallow arc needs a closer fit than a semicircle to support its radius", () => {
  assert.ok(!roundFitMeasured(10000, 1, 0));
  assert.ok(!roundFitMeasured(5, 5, 0.001));
  assert.ok(roundFitMeasured(5, 10, 0.001));
  const arc = arcPoints(10, 0, Math.PI / 6, 12);
  assert.equal(classifyEdge(arc).kind, "arc");
  assert.equal(classifyEdge(arc.map(p => vec(p.x, p.y * 0.95, 0))).kind, "curve");
  assert.ok(!arcFitMeasured(3, 3, 10));
  assert.ok(arcFitMeasured(3, 3 * Math.SQRT2, (3 * Math.PI) / 2));
});

// A face as flat arrays: positions, normals and triangle indices.
function grid(rows, cols, point, normal) {
  const pos = [], nrm = [], idx = [];
  for (let i = 0; i <= rows; i++) {
    for (let j = 0; j <= cols; j++) {
      const p = point(i / rows, j / cols), n = normal(i / rows, j / cols);
      pos.push(p.x, p.y, p.z);
      nrm.push(n.x, n.y, n.z);
    }
  }
  for (let i = 0; i < rows; i++) {
    for (let j = 0; j < cols; j++) {
      const a = i * (cols + 1) + j, b = a + 1, c = a + cols + 1, d = c + 1;
      idx.push(a, b, d, a, d, c);
    }
  }
  return { pos: new Float32Array(pos), nrm: new Float32Array(nrm), idx: new Uint32Array(idx), last: rows * cols * 2 - 1 };
}

test("a plane through a face", () => {
  const n = vec(0, -0.6, 0.8);
  const face = grid(4, 4, (u, v) => vec(10 * u, 8 * v * 0.8, 3 + 8 * v * 0.6), () => n);
  const out = classifyFace(face.pos, face.nrm, face.idx, 0, face.last);
  assert.equal(out.kind, "plane");
  nearPoint(out.n, n, 1e-6);
  near(out.thru.z - 3 - (out.thru.y / 0.8) * 0.6, 0, 1e-4, "thru lies on the plane");
});

test("a cylinder through a face, with its radius, axis line and direction", () => {
  const r = 4, c = vec(1, 2, 0);
  const face = grid(3, 24, (u, v) => vec(c.x + r * Math.cos(v * Math.PI), c.y + r * Math.sin(v * Math.PI), 10 * u),
    (u, v) => vec(Math.cos(v * Math.PI), Math.sin(v * Math.PI), 0));
  const out = classifyFace(face.pos, face.nrm, face.idx, 0, face.last);
  assert.equal(out.kind, "cylinder");
  near(out.r, r, 1e-3);
  near(Math.abs(out.dir.z), 1, 1e-6);
  near(Math.hypot(out.axis.x - c.x, out.axis.y - c.y), 0, 1e-3, "axis line");
});

test("a bore measuring 20.00 by 19.96 mm has no single diameter", () => {
  const face = grid(2, 48, (u, v) => vec(10 * Math.cos(2 * Math.PI * v), 9.98 * Math.sin(2 * Math.PI * v), 5 * u),
    (u, v) => vec(Math.cos(2 * Math.PI * v) / 10, Math.sin(2 * Math.PI * v) / 9.98, 0));
  assert.equal(classifyFace(face.pos, face.nrm, face.idx, 0, face.last).kind, "curved");
});

test("a doubly curved face is reported as curved with a point near it", () => {
  const face = grid(8, 8, (u, v) => {
    const a = u * Math.PI / 2, b = v * Math.PI / 2;
    return vec(5 * Math.cos(a) * Math.cos(b), 5 * Math.cos(a) * Math.sin(b), 5 * Math.sin(a));
  }, (u, v) => {
    const a = u * Math.PI / 2, b = v * Math.PI / 2;
    return vec(Math.cos(a) * Math.cos(b), Math.cos(a) * Math.sin(b), Math.sin(a));
  });
  const out = classifyFace(face.pos, face.nrm, face.idx, 0, face.last);
  assert.equal(out.kind, "curved");
  assert.ok(out.near.x > 0 && out.near.z > 0);
});

test("a triangle finds its face range", () => {
  const faces = new Uint32Array([0, 3, 4, 4, 7, 9]);
  assert.equal(faceAtTriangle(faces, 0), 0);
  assert.equal(faceAtTriangle(faces, 4), 1);
  assert.equal(faceAtTriangle(faces, 5), -1);
  assert.equal(faceAtTriangle(faces, 9), 2);
  assert.equal(faceAtTriangle(faces, 10), -1);
});

// A unit cube with each side its own pair of triangles and its own vertices.
function cube() {
  const sides = [
    [[0, 0, 0], [0, 1, 0], [1, 1, 0], [1, 0, 0]], [[0, 0, 1], [1, 0, 1], [1, 1, 1], [0, 1, 1]],
    [[0, 0, 0], [1, 0, 0], [1, 0, 1], [0, 0, 1]], [[0, 1, 0], [0, 1, 1], [1, 1, 1], [1, 1, 0]],
    [[0, 0, 0], [0, 0, 1], [0, 1, 1], [0, 1, 0]], [[1, 0, 0], [1, 1, 0], [1, 1, 1], [1, 0, 1]],
  ];
  const pos = [], idx = [], faces = [];
  sides.forEach((quad, s) => {
    quad.forEach((p) => pos.push(...p));
    idx.push(s * 4, s * 4 + 1, s * 4 + 2, s * 4, s * 4 + 2, s * 4 + 3);
    faces.push(s * 2, s * 2 + 1);
  });
  return { pos: new Float32Array(pos), idx: new Uint32Array(idx), faces: new Uint32Array(faces) };
}

test("a cube's faces meet in twelve straight edges, its creases likewise", () => {
  const { pos, idx, faces } = cube();
  for (const ranges of [faces, new Uint32Array(0)]) {
    const e = solidEdges(pos, idx, ranges);
    assert.equal(e.starts.length - 1, 12);
    for (let i = 0; i < 12; i++) {
      const pts = [];
      for (let k = e.starts[i]; k < e.starts[i + 1]; k++) pts.push(vec(e.points[k * 3], e.points[k * 3 + 1], e.points[k * 3 + 2]));
      const edge = classifyEdge(pts);
      assert.equal(edge.kind, "straight");
      near(edge.length, 1);
    }
  }
});
