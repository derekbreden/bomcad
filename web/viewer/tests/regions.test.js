// A click on a solid that states no CAD faces selects the region the app selects and writes the
// same `face:` line: every click of crates/render/fixtures/regions.json, which the Rust test
// crates/render/tests/regions.rs writes from what the app's 3D view does with it.
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { decodeSceneFile } from "../scene-file.js";
import { buildChunks, raycastSolid } from "../surface.js";
import { facePick, vec } from "../fit.js";
import { regionIndex, regionAt, regionKind, faceWords, ranges } from "../regions.js";
import { formatPick, fnum } from "../pick-text.js";

const repo = new URL("../../../", import.meta.url);
const clicks = JSON.parse(fs.readFileSync(new URL("crates/render/fixtures/regions.json", repo), "utf8"));
const scenes = new Map();
const sceneOf = (file) => {
  if (!scenes.has(file)) scenes.set(file, decodeSceneFile(fs.readFileSync(new URL(`examples/pump-mount/${file}`, repo))));
  return scenes.get(file);
};

function area(pos, idx, triangles) {
  let sum = 0;
  for (const t of triangles) {
    const p = (k) => [0, 1, 2].map((c) => pos[idx[t * 3 + k] * 3 + c]);
    const [a, b, c] = [p(0), p(1), p(2)];
    const u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]], v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    sum += Math.hypot(u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]) / 2;
  }
  return Math.round(sum * 10) / 10;
}

test("the fixture has the bracket's upright and the pump's side", () => {
  assert.ok(clicks.some((c) => c.solid === "bracket" && c.area === 1740 && c.face.startsWith("face: plane")));
  assert.ok(clicks.some((c) => c.solid === "pump" && c.face.startsWith("face: cylinder")));
});

for (const click of clicks) {
  test(`a click on ${click.solid} in ${click.file} reads as the app reads it`, () => {
    const solid = sceneOf(click.file).solids.find((s) => s.name === click.solid);
    const { positions: pos, indices: idx } = solid;
    assert.equal(solid.faces.length, 0, "the solid states no faces");
    const origin = vec(...click.from), dir = vec(...click.dir);
    const hit = raycastSolid(origin, dir, pos, idx, buildChunks(pos, idx));
    assert.equal(hit.triangle, click.triangle);
    const point = vec(origin.x + dir.x * hit.t, origin.y + dir.y * hit.t, origin.z + dir.z * hit.t);
    const region = regionAt(regionIndex(pos, idx), hit.triangle);
    assert.equal(region.length, click.triangles);
    assert.equal(area(pos, idx, region), click.area);
    const kind = regionKind(pos, idx, region, point);
    assert.equal(formatPick(facePick(kind)), click.face);
    assert.equal(faceWords(kind, fnum), click.words);
    assert.equal(ranges(region).reduce((n, [a, b]) => n + b - a + 1, 0), region.length);
  });
}
